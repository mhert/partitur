#![allow(clippy::unwrap_used)]

use super::*;
use crate::app::test_support::backend_id;
use crate::child_settings::ChildSettings;
use crate::ids::{ConfigValueId, RepositoryId};
use crate::proposal_settings::{Picked, Suggested};
use crate::review::ReviewMode;

/// The session id `n`, fixed so its text sorts by `n`.
fn session(n: u8) -> SessionId {
    format!("00000000-0000-0000-0000-0000000000{n:02}")
        .parse()
        .unwrap()
}

/// The proposal id `n`, fixed so its text sorts by `n`.
fn proposal(n: u8) -> ProposalId {
    format!("00000000-0000-0000-0000-0000000001{n:02}")
        .parse()
        .unwrap()
}

/// The project id `n`.
fn project(n: u8) -> ProjectId {
    format!("00000000-0000-0000-0000-0000000002{n:02}")
        .parse()
        .unwrap()
}

/// A row for a child in `repository` that would set `backend` and `model`.
fn row(repository: &str, backend: &str, model: Option<&str>) -> SettingsChoice {
    let settings = ChildSettings {
        backend: backend_id(backend),
        model: model.map(ConfigValueId::new),
        effort: None,
        review: ReviewMode::None,
    };
    SettingsChoice {
        child: session(99),
        repository: RepositoryId::try_from(repository).unwrap(),
        title: "child".into(),
        current: settings.clone(),
        pending: false,
        settings,
        in_turn: false,
        suggested: Suggested::default(),
        picked: Picked::default(),
        review_picked: false,
    }
}

/// What `row` wants for a card in `project`.
fn wants(row: &SettingsChoice, project: &ProjectId) -> ModelDemand {
    ModelDemand {
        backend: row.settings.backend.clone(),
        project: project.clone(),
        repository: row.repository.clone(),
        model: row.settings.model.clone(),
    }
}

/// The demand of `cards` with every card undecided, every orchestrator in project 1, every
/// backend configured and `selected` selected.
fn demand_of(cards: &SettingsCards, selected: Option<&SessionId>) -> Vec<ModelDemand> {
    cards.demand(selected, &|_, _| true, &|_| Some(project(1)), &|_, _| true)
}

#[test]
fn a_shown_card_wants_its_rows() {
    let mut cards = SettingsCards::default();
    let api = row("api", "a", Some("big"));

    cards.shown(proposal(1), session(1), vec![api.clone()]);

    assert_eq!(demand_of(&cards, None), vec![wants(&api, &project(1))]);
}

#[test]
fn showing_the_same_proposal_again_replaces_its_rows() {
    let mut cards = SettingsCards::default();
    let api = row("api", "a", Some("big"));
    let web = row("web", "b", None);
    cards.shown(proposal(1), session(1), vec![api]);

    cards.shown(proposal(1), session(1), vec![web.clone()]);

    assert_eq!(demand_of(&cards, None), vec![wants(&web, &project(1))]);
}

#[test]
fn a_decided_card_goes() {
    let mut cards = SettingsCards::default();
    let web = row("web", "b", None);
    cards.shown(proposal(1), session(1), vec![row("api", "a", None)]);
    cards.shown(proposal(2), session(1), vec![web.clone()]);

    cards.decided(&proposal(1));

    assert_eq!(demand_of(&cards, None), vec![wants(&web, &project(1))]);
}

#[test]
fn forgetting_an_orchestrator_drops_its_cards_and_leaves_the_others() {
    let mut cards = SettingsCards::default();
    let web = row("web", "b", None);
    cards.shown(proposal(1), session(1), vec![row("api", "a", None)]);
    cards.shown(proposal(2), session(1), vec![row("api", "b", None)]);
    cards.shown(proposal(3), session(2), vec![web.clone()]);

    cards.forget(&session(1));

    assert!(!cards.holds(&session(1)));
    assert!(cards.holds(&session(2)));
    assert_eq!(demand_of(&cards, None), vec![wants(&web, &project(1))]);
}

#[test]
fn deciding_an_unknown_proposal_changes_nothing() {
    let mut cards = SettingsCards::default();
    let api = row("api", "a", None);
    cards.shown(proposal(1), session(1), vec![api.clone()]);

    cards.decided(&proposal(2));

    assert_eq!(demand_of(&cards, None), vec![wants(&api, &project(1))]);
}

#[test]
fn a_card_whose_proposal_is_no_longer_undecided_wants_nothing() {
    let mut cards = SettingsCards::default();
    let web = row("web", "a", None);
    cards.shown(proposal(1), session(1), vec![row("api", "a", None)]);
    cards.shown(proposal(2), session(2), vec![web.clone()]);

    let demand = cards.demand(
        None,
        &|orchestrator, asked| !(*orchestrator == session(1) && *asked == proposal(1)),
        &|_| Some(project(1)),
        &|_, _| true,
    );

    assert_eq!(demand, vec![wants(&web, &project(1))]);
}

#[test]
fn a_card_whose_orchestrator_is_gone_wants_nothing() {
    let mut cards = SettingsCards::default();
    let web = row("web", "a", None);
    cards.shown(proposal(1), session(1), vec![row("api", "a", None)]);
    cards.shown(proposal(2), session(2), vec![web.clone()]);

    let demand = cards.demand(
        None,
        &|_, _| true,
        &|orchestrator| (*orchestrator == session(2)).then(|| project(2)),
        &|_, _| true,
    );

    assert_eq!(demand, vec![wants(&web, &project(2))]);
}

#[test]
fn the_orchestrator_is_not_looked_up_for_a_card_no_longer_undecided() {
    let mut cards = SettingsCards::default();
    cards.shown(proposal(1), session(1), vec![row("api", "a", None)]);
    let looked_up = std::cell::Cell::new(false);

    let demand = cards.demand(
        None,
        &|_, _| false,
        &|_| {
            looked_up.set(true);
            Some(project(1))
        },
        &|_, _| true,
    );

    assert!(demand.is_empty());
    assert!(!looked_up.get());
}

#[test]
fn a_row_on_a_backend_that_is_not_configured_wants_nothing() {
    let mut cards = SettingsCards::default();
    let api = row("api", "a", Some("big"));
    cards.shown(
        proposal(1),
        session(1),
        vec![row("web", "gone", None), api.clone()],
    );

    let demand = cards.demand(None, &|_, _| true, &|_| Some(project(1)), &|_, backend| {
        *backend == backend_id("a")
    });

    assert_eq!(demand, vec![wants(&api, &project(1))]);
}

#[test]
fn the_selected_sessions_cards_come_first_then_by_orchestrator_and_proposal() {
    let mut cards = SettingsCards::default();
    let first = row("one", "a", None);
    let second = row("two", "a", None);
    let third = row("three", "a", None);
    let fourth = row("four", "a", None);
    cards.shown(proposal(2), session(1), vec![third.clone()]);
    cards.shown(proposal(1), session(2), vec![fourth.clone()]);
    cards.shown(proposal(4), session(3), vec![second.clone()]);
    cards.shown(proposal(3), session(3), vec![first.clone()]);
    cards.shown(proposal(5), session(1), vec![]);

    let demand = demand_of(&cards, Some(&session(3)));

    let in_project = |row: &SettingsChoice| wants(row, &project(1));
    assert_eq!(
        demand,
        vec![
            in_project(&first),
            in_project(&second),
            in_project(&third),
            in_project(&fourth)
        ]
    );
}

#[test]
fn the_cards_of_one_orchestrator_come_by_proposal_as_text() {
    let mut cards = SettingsCards::default();
    let row_of = |n: u8| row(&format!("repo{n}"), "a", None);
    for n in [3, 1, 4, 2] {
        cards.shown(proposal(n), session(1), vec![row_of(n)]);
    }

    let demand = demand_of(&cards, Some(&session(1)));

    let wanted: Vec<ModelDemand> = (1..=4).map(|n| wants(&row_of(n), &project(1))).collect();
    assert_eq!(demand, wanted);
}

#[test]
fn every_row_of_a_card_wants_its_backend_repository_and_model_in_the_cards_project() {
    let mut cards = SettingsCards::default();
    let api = row("api", "a", Some("big"));
    let web = row("web", "b", None);
    cards.shown(proposal(1), session(1), vec![api.clone(), web.clone()]);

    let demand = cards.demand(None, &|_, _| true, &|_| Some(project(7)), &|_, _| true);

    assert_eq!(
        demand,
        vec![
            ModelDemand {
                backend: backend_id("a"),
                project: project(7),
                repository: RepositoryId::try_from("api").unwrap(),
                model: Some(ConfigValueId::new("big")),
            },
            ModelDemand {
                backend: backend_id("b"),
                project: project(7),
                repository: RepositoryId::try_from("web").unwrap(),
                model: None,
            },
        ]
    );
}
