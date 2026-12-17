#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::test_support::simulator;
use iced::widget::Id;
use partitur_core::{
    AgentUpdate, BackendEvent, ConfigCategory, ConfigChoice, ConfigId, ConfigOption, ConfigOutcome,
    ConfigValueId, Decision, Entry, OrchestratorTool, ProposalId, ProposedSettings, ReviewMode,
    Suggested,
};

use super::*;
use crate::app::{BareKey, Message, Tab, update, view};
use crate::session_view::SessionMessage;
use crate::test_support::{
    Orchestrated, deliver, deliver_tool, end_turn, orchestrated, orchestrated_on_two_backends,
};

/// Feeds every message through `update`, dropping the tasks: the simulator cannot run them.
fn apply(fixture: &mut Orchestrated, messages: impl IntoIterator<Item = Message>) {
    for message in messages {
        let _task = update(&mut fixture.state, message);
    }
}

fn settings(id: &ProposalId, message: SettingsMessage) -> Message {
    Message::Session(SessionMessage::Settings(id.clone(), message))
}

fn widget(id: &ProposalId, name: &str) -> Id {
    Id::from(format!("settings-{id}-{name}"))
}

/// The options the child's agent reports: the model `opus` (`Opus 5`) on `high` effort, and
/// `sonnet` (`Sonnet 5`) besides.
fn options() -> Vec<ConfigOption> {
    let picker = |id: &str, category, current: &str, choices: &[(&str, &str)]| ConfigOption {
        id: ConfigId::new(id),
        name: id.into(),
        category,
        current: ConfigValueId::new(current),
        choices: choices
            .iter()
            .map(|(value, name)| ConfigChoice {
                id: ConfigValueId::new(*value),
                name: (*name).into(),
            })
            .collect(),
    };
    vec![
        picker(
            "model",
            ConfigCategory::Model,
            "opus",
            &[("opus", "Opus 5"), ("sonnet", "Sonnet 5")],
        ),
        picker(
            "effort",
            ConfigCategory::Effort,
            "high",
            &[("high", "High"), ("low", "Low")],
        ),
    ]
}

/// Lets the child's agent report [`options`].
fn report_options(fixture: &mut Orchestrated) {
    let child = fixture.child.clone();
    deliver(
        &mut fixture.state,
        BackendEvent::Update {
            session: child,
            update: AgentUpdate::ConfigOptions(options()),
        },
    );
}

/// The orchestrator proposes `suggested` for its child; returns the proposal.
fn propose(fixture: &mut Orchestrated, suggested: Suggested) -> ProposalId {
    let children = vec![ProposedSettings {
        child: fixture.child.clone(),
        suggested,
    }];
    deliver_tool(
        &mut fixture.state,
        fixture.orchestrator.clone(),
        OrchestratorTool::ConfigureChildren(children),
    );
    assert_eq!(fixture.state.error, None);
    fixture.state.tab = Tab::Session;
    fixture
        .state
        .session
        .settings
        .keys()
        .map(|(_, id)| id.clone())
        .next()
        .expect("the proposal gets a draft")
}

fn review(mode: ReviewMode) -> Suggested {
    Suggested {
        review: Some(mode),
        ..Suggested::default()
    }
}

/// The decision on the settings proposal `id` in the orchestrator's transcript.
fn decision(fixture: &Orchestrated, id: &ProposalId) -> Option<Decision> {
    let model = fixture.state.app.session_view().unwrap();
    model.entries.iter().find_map(|entry| match entry {
        Entry::Settings {
            id: existing,
            decision,
            ..
        } if existing == id => decision.clone(),
        _ => None,
    })
}

fn draft<'f>(fixture: &'f Orchestrated, id: &ProposalId) -> Option<&'f SettingsDraft> {
    fixture
        .state
        .session
        .settings
        .get(&(fixture.orchestrator.clone(), id.clone()))
}

#[test]
fn the_card_shows_current_and_new_values() {
    let mut fixture = orchestrated();
    report_options(&mut fixture);
    let child = fixture.child.clone();
    end_turn(&mut fixture.state, &child);
    let id = propose(
        &mut fixture,
        Suggested {
            model: Some("sonnet".into()),
            review: Some(ReviewMode::AtEnd),
            ..Suggested::default()
        },
    );

    let mut ui = simulator(view(&fixture.state));
    ui.find("New settings for 1 child").unwrap();
    ui.find("api · API endpoint").unwrap();
    // The model by the name its agent lists, the review as the split card's switch says it.
    ui.find("Opus 5 → Sonnet 5").unwrap();
    ui.find("None → At the end").unwrap();
    // The backend and the effort stay, so they are not listed.
    assert!(ui.find("claude → claude").is_err());
    assert!(ui.find("High → High").is_err());
    assert!(ui.find("no change").is_err());
    assert!(ui.find(NEW_AGENT).is_err());
    assert!(ui.find(AFTER_TURN).is_err());
    ui.find("Approve").unwrap();
    ui.find("Reject").unwrap();
    ui.find(widget(&id, "note")).unwrap();
    ui.find(widget(&id, "row-0")).unwrap();
}

#[test]
fn a_row_that_changes_nothing_says_so() {
    let mut fixture = orchestrated();
    let child = fixture.child.clone();
    end_turn(&mut fixture.state, &child);
    propose(&mut fixture, review(ReviewMode::None));

    let mut ui = simulator(view(&fixture.state));
    ui.find("no change").unwrap();
}

#[test]
fn the_header_counts_the_children() {
    assert_eq!(header(1), "New settings for 1 child");
    assert_eq!(header(3), "New settings for 3 children");
}

#[test]
fn a_backend_switch_row_warns_about_memory() {
    let mut fixture = orchestrated_on_two_backends();
    let child = fixture.child.clone();
    end_turn(&mut fixture.state, &child);
    propose(
        &mut fixture,
        Suggested {
            backend: Some("claude-work".into()),
            ..Suggested::default()
        },
    );

    let mut ui = simulator(view(&fixture.state));
    ui.find("claude-main → claude-work").unwrap();
    ui.find(NEW_AGENT).unwrap();
    assert_eq!(
        NEW_AGENT,
        "the new agent remembers none of its conversation"
    );
    assert!(ui.find(AFTER_TURN).is_err());
}

#[test]
fn a_row_in_a_turn_says_when_it_applies() {
    let mut fixture = orchestrated();
    propose(&mut fixture, review(ReviewMode::AtEnd));

    let mut ui = simulator(view(&fixture.state));
    ui.find("None → At the end").unwrap();
    ui.find(AFTER_TURN).unwrap();
    assert_eq!(AFTER_TURN, "applies when its turn ends");
}

#[test]
fn approve_calls_the_app_and_marks_the_card_decided() {
    let mut fixture = orchestrated();
    let child = fixture.child.clone();
    end_turn(&mut fixture.state, &child);
    let id = propose(&mut fixture, review(ReviewMode::AtEnd));

    let mut ui = simulator(view(&fixture.state));
    ui.click("Approve").unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    assert_eq!(messages, [settings(&id, SettingsMessage::Approve)]);
    apply(&mut fixture, messages);

    assert_eq!(fixture.state.error, None);
    let Some(Decision::Configured(configured)) = decision(&fixture, &id) else {
        panic!("the proposal is approved");
    };
    assert_eq!(configured.len(), 1);
    assert_eq!(configured[0].child, child);
    assert_eq!(configured[0].settings.review, ReviewMode::AtEnd);
    assert_eq!(configured[0].outcome, ConfigOutcome::Applied);
    assert!(draft(&fixture, &id).is_none());
    let mut ui = simulator(view(&fixture.state));
    ui.find(APPROVED).unwrap();
    assert_eq!(APPROVED, "settings approved by you");
    assert!(ui.find("Approve").is_err());
    // Each approved child with the values it got and how they reached it.
    ui.find("api · API endpoint").unwrap();
    ui.find("claude · agent default · agent default · review At the end")
        .unwrap();
    ui.find("applied").unwrap();
}

#[test]
fn the_decided_card_says_when_the_settings_apply() {
    let mut fixture = orchestrated();
    let id = propose(&mut fixture, review(ReviewMode::AtEnd));

    apply(&mut fixture, [settings(&id, SettingsMessage::Approve)]);

    assert_eq!(fixture.state.error, None);
    let mut ui = simulator(view(&fixture.state));
    ui.find("claude · agent default · agent default · review At the end")
        .unwrap();
    ui.find(AFTER_TURN).unwrap();
}

#[test]
fn both_cards_name_the_child_from_the_same_source() {
    let mut fixture = orchestrated();
    let child = fixture.child.clone();
    end_turn(&mut fixture.state, &child);
    let id = propose(&mut fixture, review(ReviewMode::AtEnd));
    // The tree knows the child by a newer title than the row started with.
    fixture
        .state
        .app
        .rename_session(child, "Renamed endpoint")
        .unwrap();
    let model = fixture.state.app.session_view().unwrap();
    let row = &draft(&fixture, &id).unwrap().configure.rows()[0];
    let undecided = child_name(&model, &row.child, &row.title);
    drop(model);

    apply(&mut fixture, [settings(&id, SettingsMessage::Approve)]);

    assert_eq!(undecided, "api · Renamed endpoint");
    let mut ui = simulator(view(&fixture.state));
    ui.find("api · Renamed endpoint").unwrap();
}

#[test]
fn a_card_with_no_child_left_offers_only_reject() {
    let mut fixture = orchestrated();
    let id = ProposalId::new();
    let proposed = partitur_core::TranscriptRecord::SettingsProposed {
        id: id.clone(),
        children: vec![ProposedSettings {
            child: partitur_core::SessionId::new(),
            suggested: review(ReviewMode::AtEnd),
        }],
    };
    crate::test_support::feed(&mut fixture.state, &fixture.orchestrator.clone(), proposed);
    fixture.state.tab = Tab::Session;

    let mut ui = simulator(view(&fixture.state));
    ui.find(NO_CHILD_LEFT).unwrap();
    assert_eq!(NO_CHILD_LEFT, "no child left to configure");
    ui.click("Approve").unwrap();
    let clicked: Vec<Message> = ui.into_messages().collect();
    assert!(
        !clicked.contains(&settings(&id, SettingsMessage::Approve)),
        "Approve is disabled: {clicked:?}"
    );

    apply(&mut fixture, [settings(&id, SettingsMessage::Reject)]);

    assert_eq!(fixture.state.error, None);
    assert_eq!(
        decision(&fixture, &id),
        Some(Decision::Rejected { note: None })
    );
}

#[test]
fn rejecting_with_a_note_records_it() {
    let mut fixture = orchestrated();
    let id = propose(&mut fixture, review(ReviewMode::AtEnd));

    apply(
        &mut fixture,
        [
            settings(&id, SettingsMessage::EditNote("not now".into())),
            settings(&id, SettingsMessage::Reject),
        ],
    );

    assert_eq!(fixture.state.error, None);
    assert_eq!(
        decision(&fixture, &id),
        Some(Decision::Rejected {
            note: Some("not now".into())
        })
    );
    assert!(draft(&fixture, &id).is_none());
    let mut ui = simulator(view(&fixture.state));
    ui.find(REJECTED).unwrap();
    assert_eq!(REJECTED, "rejected by you");
    ui.find("not now").unwrap();
}

#[test]
fn enter_approves_the_settings_card() {
    let mut fixture = orchestrated();
    let child = fixture.child.clone();
    end_turn(&mut fixture.state, &child);
    let id = propose(&mut fixture, review(ReviewMode::AtEnd));

    apply(&mut fixture, [Message::Key(BareKey::Enter)]);

    assert_eq!(fixture.state.error, None);
    assert!(matches!(
        decision(&fixture, &id),
        Some(Decision::Configured(_))
    ));
}

#[test]
fn a_row_opens_into_the_pickers_of_the_split_card() {
    let mut fixture = orchestrated_on_two_backends();
    let child = fixture.child.clone();
    end_turn(&mut fixture.state, &child);
    let id = propose(&mut fixture, review(ReviewMode::AtEnd));

    let mut ui = simulator(view(&fixture.state));
    ui.click(widget(&id, "row-0")).unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    assert_eq!(messages, [settings(&id, SettingsMessage::OpenRow(0))]);
    apply(&mut fixture, messages);

    let mut ui = simulator(view(&fixture.state));
    for picker in ["backend-0", "model-0", "effort-0", "review-0-none"] {
        ui.find(widget(&id, picker)).unwrap();
    }
    ui.click(widget(&id, "review-0-each")).unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    assert_eq!(
        messages,
        [settings(
            &id,
            SettingsMessage::SetReview(0, ReviewMode::EachUnit)
        )]
    );
    apply(&mut fixture, messages);
    apply(
        &mut fixture,
        [settings(
            &id,
            SettingsMessage::SetBackend(0, crate::test_support::backend_id("claude-work")),
        )],
    );

    let row = &draft(&fixture, &id).unwrap().configure.rows()[0];
    assert_eq!(row.settings.review, ReviewMode::EachUnit);
    assert_eq!(row.settings.backend.to_string(), "claude-work");
    let mut ui = simulator(view(&fixture.state));
    ui.find(NEW_AGENT).unwrap();
    drop(ui);

    apply(&mut fixture, [settings(&id, SettingsMessage::CloseRow)]);
    let mut ui = simulator(view(&fixture.state));
    assert!(ui.find(widget(&id, "backend-0")).is_err());
    ui.find("claude-main → claude-work").unwrap();
    ui.find("None → After each unit").unwrap();
}

#[test]
fn a_pending_current_value_is_marked() {
    let mut fixture = orchestrated();
    // The child is in its turn, so the first approved change stays pending.
    let first = propose(&mut fixture, review(ReviewMode::AtEnd));
    apply(&mut fixture, [settings(&first, SettingsMessage::Approve)]);
    assert_eq!(fixture.state.error, None);

    let second = propose(&mut fixture, review(ReviewMode::EachUnit));
    assert_ne!(first, second);

    let mut ui = simulator(view(&fixture.state));
    ui.find("At the end pending → After each unit").unwrap();
}

#[test]
fn the_note_keeps_enter_to_itself() {
    let mut fixture = orchestrated();
    let id = propose(&mut fixture, review(ReviewMode::AtEnd));

    let mut ui = simulator(view(&fixture.state));
    ui.click(widget(&id, "note")).unwrap();
    assert_eq!(
        ui.tap_key(iced::keyboard::key::Named::Enter),
        iced::event::Status::Captured
    );
    let messages: Vec<Message> = ui.into_messages().collect();
    assert!(!messages.contains(&settings(&id, SettingsMessage::Approve)));
}

#[test]
fn a_row_shows_the_asked_for_note() {
    let mut fixture = orchestrated();
    report_options(&mut fixture);
    let child = fixture.child.clone();
    end_turn(&mut fixture.state, &child);
    let id = propose(
        &mut fixture,
        Suggested {
            model: Some("gpt-9".into()),
            ..Suggested::default()
        },
    );
    // The row starts on the child's own model.
    assert_eq!(
        draft(&fixture, &id).unwrap().configure.rows()[0]
            .settings
            .model
            .as_ref()
            .map(ToString::to_string)
            .as_deref(),
        Some("opus")
    );

    apply(&mut fixture, [settings(&id, SettingsMessage::OpenRow(0))]);

    let mut ui = simulator(view(&fixture.state));
    ui.find("asked for model \"gpt-9\"").unwrap();
    assert!(ui.find("from orchestrator").is_err());
}

#[test]
fn a_row_takes_the_suggestion_when_its_list_arrives() {
    let mut fixture = orchestrated();
    let child = fixture.child.clone();
    end_turn(&mut fixture.state, &child);
    let wanted = || Suggested {
        model: Some("sonnet".into()),
        ..Suggested::default()
    };
    let id = propose(&mut fixture, wanted());
    let model = |fixture: &Orchestrated, id: &ProposalId| {
        draft(fixture, id).unwrap().configure.rows()[0]
            .settings
            .model
            .as_ref()
            .map(ToString::to_string)
    };
    // Without the child's list the suggestion cannot be used yet.
    assert_eq!(model(&fixture, &id), None);
    apply(&mut fixture, [settings(&id, SettingsMessage::OpenRow(0))]);
    let mut ui = simulator(view(&fixture.state));
    ui.find("asked for model \"sonnet\"").unwrap();
    drop(ui);

    report_options(&mut fixture);

    assert_eq!(model(&fixture, &id).as_deref(), Some("sonnet"));
    let mut ui = simulator(view(&fixture.state));
    assert!(ui.find("asked for model \"sonnet\"").is_err());
}

#[test]
fn a_row_keeps_a_model_the_user_picked_when_its_list_arrives() {
    let mut fixture = orchestrated();
    let child = fixture.child.clone();
    end_turn(&mut fixture.state, &child);
    let id = propose(
        &mut fixture,
        Suggested {
            model: Some("sonnet".into()),
            ..Suggested::default()
        },
    );
    apply(
        &mut fixture,
        [settings(&id, SettingsMessage::SetModel(0, None))],
    );

    report_options(&mut fixture);

    let row = &draft(&fixture, &id).unwrap().configure.rows()[0];
    assert_eq!(row.settings.model, None);
}

#[test]
fn a_row_forgets_the_turn_once_it_ends() {
    let mut fixture = orchestrated();
    let id = propose(&mut fixture, review(ReviewMode::AtEnd));
    apply(
        &mut fixture,
        [settings(
            &id,
            SettingsMessage::SetReview(0, ReviewMode::EachUnit),
        )],
    );
    let mut ui = simulator(view(&fixture.state));
    ui.find(AFTER_TURN).unwrap();
    drop(ui);

    let child = fixture.child.clone();
    end_turn(&mut fixture.state, &child);

    let row = &draft(&fixture, &id).unwrap().configure.rows()[0];
    assert!(!row.in_turn);
    // The user's pick stays.
    assert_eq!(row.settings.review, ReviewMode::EachUnit);
    let mut ui = simulator(view(&fixture.state));
    assert!(ui.find(AFTER_TURN).is_err());
    ui.find("None → After each unit").unwrap();
}

#[test]
fn a_row_forgets_a_pending_change_once_it_applies() {
    let mut fixture = orchestrated();
    let first = propose(&mut fixture, review(ReviewMode::AtEnd));
    apply(&mut fixture, [settings(&first, SettingsMessage::Approve)]);
    let second = propose(&mut fixture, review(ReviewMode::EachUnit));
    let mut ui = simulator(view(&fixture.state));
    ui.find("At the end pending → After each unit").unwrap();
    drop(ui);

    let child = fixture.child.clone();
    end_turn(&mut fixture.state, &child);

    assert!(!draft(&fixture, &second).unwrap().configure.rows()[0].pending);
    let mut ui = simulator(view(&fixture.state));
    ui.find("At the end → After each unit").unwrap();
}

#[test]
fn a_card_whose_child_was_deleted_still_decides() {
    let mut fixture = orchestrated();
    let child = fixture.child.clone();
    end_turn(&mut fixture.state, &child);
    // The proposal names the child and one that no longer exists.
    let id = ProposalId::new();
    let gone = partitur_core::SessionId::new();
    let proposed = partitur_core::TranscriptRecord::SettingsProposed {
        id: id.clone(),
        children: vec![
            ProposedSettings {
                child: child.clone(),
                suggested: review(ReviewMode::AtEnd),
            },
            ProposedSettings {
                child: gone,
                suggested: review(ReviewMode::AtEnd),
            },
        ],
    };
    crate::test_support::feed(&mut fixture.state, &fixture.orchestrator.clone(), proposed);
    fixture.state.tab = Tab::Session;

    let mut ui = simulator(view(&fixture.state));
    ui.find("New settings for 1 child").unwrap();
    ui.click("Approve").unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    apply(&mut fixture, messages);

    assert_eq!(fixture.state.error, None);
    let Some(Decision::Configured(configured)) = decision(&fixture, &id) else {
        panic!("the proposal is approved");
    };
    assert_eq!(configured.len(), 1);
    assert_eq!(configured[0].child, child);
}
