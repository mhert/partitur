#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::machine_path::{Machine, MachinePath};
use crate::testing::at;
use std::sync::Arc;

use crate::app::reviews::{review_instructions, reviews_off_note};
use crate::app::test_support::{
    CHECKPOINT, Fixture, answer_files, app_on, at_task_four, attached_child, attached_session,
    backend_id, call_propose, call_send_to_child, call_tool, connect_host_offering, decision,
    deferred, end_with, ended_at_checkpoint, event, finish, fixture_on, host_config, last_prompt,
    lose_host, orchestrate, project_dir, prompts, proposal_id, proposal_settings, proposed,
    reach_checkpoint, read_request, remote_app, remote_project, repository, saved, select, send,
    status, store_with, stored_session, two_children, unattached_child,
};
use crate::app::tests::agent_options;
use crate::app::{App, AppError};
use crate::archive::Archived;
use crate::backend::{AgentUpdate, BackendEvent, PromptContent, SessionFailure, StopReason};
use crate::backend::{Decision, OrchestratorTool};
use crate::child_settings::{ChildSettings, ConfigOutcome};
use crate::child_settings::{ConfiguredChild, ProposedSettings};
use crate::clock::Clock as _;
use crate::config_file::HostConfig;
use crate::host::{HostFacts, NotConnected};
use crate::ids::ProposalId;
use crate::ids::{
    BackendInfo, BackendSessionId, ConfigId, ConfigValueId, PermissionId, PermissionOptionId,
    ProjectId, QuestionId, ReviewId, SessionId,
};
use crate::orchestrator::{rejection_prompt, settings_prompt};
use crate::project::Project;
use crate::proposal_settings::{Picked, Suggested};
use crate::record::TranscriptRecord;
use crate::review::{OpenReview, ReviewDecision, ReviewMode, ReviewState};
use crate::session::{Scope, Session, Status};
use crate::store::Store as _;
use crate::testing::{
    Call, GitCall, MemoryStore, RecordingBackend, RecordingReply, settle, single_claude,
};
use crate::tool_call::{PartiturTool, ToolCall, ToolRole};
use crate::tools::REVIEWS_OFF;
use crate::transcript::Entry;
use crate::workflow::Decider;

/// An open project whose app knows the backends `claude` and `work`, with an attached
/// orchestrator and an attached, idle child of it in `api` on `claude`.
struct Family {
    dir: tempfile::TempDir,
    fixture: Fixture,
    project: ProjectId,
    parent: SessionId,
    child: SessionId,
}

fn family() -> Family {
    family_on(MemoryStore::new())
}

/// [`family`] over `store`, which the project is opened on.
fn family_on(store: MemoryStore) -> Family {
    let backends = ["claude", "work"]
        .into_iter()
        .map(|name| BackendInfo {
            id: backend_id(name),
            name: name.into(),
            command: format!("agent-{name}"),
        })
        .collect();
    let dir = project_dir(&["api", "web"]);
    let mut fixture = fixture_on(store, backends, backend_id("claude"));
    let project = fixture.open(&at(dir.path()));
    let parent = attached_session(&mut fixture, &project, Scope::Project);
    let child = attached_child(&mut fixture, &project, &parent, "api", "API endpoint");
    Family {
        dir,
        fixture,
        project,
        parent,
        child,
    }
}

/// [`family`] whose child's agent reported the options of `sonnet` on `high` effort.
fn with_options() -> Family {
    let mut family = family();
    let child = family.child.clone();
    send(
        &mut family.fixture,
        &child,
        AgentUpdate::ConfigOptions(agent_options("sonnet")),
    );
    family
}

fn value(id: &str) -> ConfigValueId {
    ConfigValueId::new(id)
}

fn settings(backend: &str, model: Option<&str>, effort: Option<&str>) -> ChildSettings {
    ChildSettings {
        backend: backend_id(backend),
        model: model.map(value),
        effort: effort.map(value),
        review: ReviewMode::None,
    }
}

fn set_configs(family: &Family) -> Vec<(ConfigId, ConfigValueId)> {
    family
        .fixture
        .backend
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            Call::SetConfig {
                session,
                option,
                value,
            } if session == family.child => Some((option, value)),
            _ => None,
        })
        .collect()
}

/// Lets the backend answer the last create request of the child with `config`.
fn create_answered(family: &mut Family, config: Vec<crate::backend::ConfigOption>) {
    let calls = family.fixture.backend.calls();
    let (request, session, _) = calls.last().unwrap().as_new_session().unwrap();
    assert_eq!(session, &family.child);
    family
        .fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: family.child.clone(),
            backend_session: BackendSessionId::new("fresh"),
            config,
        })
        .unwrap();
}

fn apply(family: &mut Family, settings: ChildSettings) -> ConfigOutcome {
    let child = family.child.clone();
    family.fixture.app.apply_settings(&child, settings).unwrap()
}

#[test]
fn an_idle_attached_child_switches_model_at_once() {
    let mut family = with_options();

    let outcome = apply(&mut family, settings("claude", Some("opus"), Some("high")));

    assert_eq!(outcome, ConfigOutcome::Applied);
    assert_eq!(
        set_configs(&family),
        [(ConfigId::new("model"), value("opus"))]
    );
    let child = family.fixture.app.session(&family.child).unwrap();
    assert_eq!(child.model, Some(value("opus")));
    assert_eq!(child.effort, Some(value("high")));
}

#[test]
fn an_idle_attached_child_changes_effort_after_the_new_model_reports() {
    let mut family = with_options();

    apply(&mut family, settings("claude", Some("opus"), Some("xhigh")));

    // Sonnet offers no `xhigh`: the effort waits for the options of the new model.
    assert_eq!(
        set_configs(&family),
        [(ConfigId::new("model"), value("opus"))]
    );
    let child = family.child.clone();
    send(
        &mut family.fixture,
        &child,
        AgentUpdate::ConfigOptions(agent_options("opus")),
    );
    assert_eq!(
        set_configs(&family),
        [
            (ConfigId::new("model"), value("opus")),
            (ConfigId::new("effort"), value("xhigh"))
        ]
    );
    let child = family.fixture.app.session(&family.child).unwrap();
    assert_eq!(child.effort, Some(value("xhigh")));
}

#[test]
fn the_agent_default_sends_nothing_and_settings_equal_to_the_current_change_nothing() {
    let mut family = with_options();
    let calls = family.fixture.backend.calls().len();
    let saves = family.fixture.store.session_saves(&family.project);

    let unchanged = apply(
        &mut family,
        settings("claude", Some("sonnet"), Some("high")),
    );
    assert_eq!(family.fixture.store.session_saves(&family.project), saves);
    let defaults = apply(&mut family, settings("claude", None, None));

    assert_eq!(unchanged, ConfigOutcome::Applied);
    assert_eq!(defaults, ConfigOutcome::Applied);
    assert_eq!(family.fixture.backend.calls().len(), calls);
    assert!(family.fixture.store.session_saves(&family.project) > saves);
    let child = family.fixture.app.session(&family.child).unwrap();
    assert_eq!((child.model.clone(), child.effort.clone()), (None, None));
}

#[test]
fn a_child_without_agent_gets_the_settings_recorded() {
    let mut family = family();
    let child = family.child.clone();
    family.fixture.app.forget_session(&child);
    let calls = family.fixture.backend.calls().len();

    let outcome = apply(&mut family, settings("work", Some("opus"), Some("high")));

    assert_eq!(outcome, ConfigOutcome::Recorded);
    assert_eq!(family.fixture.backend.calls().len(), calls);
    let child = family.fixture.app.session(&family.child).unwrap();
    assert_eq!(child.backend, backend_id("work"));
    assert_eq!(child.backend_session, None);
    assert!(!child.instructions_injected);
    assert_eq!(child.model, Some(value("opus")));
    assert_eq!(child.effort, Some(value("high")));
}

#[test]
fn a_child_without_agent_and_with_a_transcript_gets_the_switch_notice() {
    let mut family = family();
    let child = family.child.clone();
    finish(&mut family.fixture, &child, "Done.");
    family.fixture.app.forget_session(&child);

    apply(&mut family, settings("work", None, None));

    let records = family
        .fixture
        .store
        .load_records(family.project.clone(), child)
        .unwrap();
    let notice = TranscriptRecord::Notice(
        "switched to work; the new agent has no memory of earlier turns".into(),
    );
    assert_eq!(records.last(), Some(&notice));
}

#[test]
fn a_backend_change_starts_a_new_agent_and_sets_the_model_after_attach() {
    let mut family = family();

    let outcome = apply(&mut family, settings("work", Some("opus"), None));

    assert_eq!(outcome, ConfigOutcome::Applied);
    assert!(matches!(
        family.fixture.backend.calls().last(),
        Some(Call::NewSession { backend, .. }) if *backend == backend_id("work")
    ));
    create_answered(&mut family, agent_options("sonnet"));
    assert_eq!(
        set_configs(&family),
        [(ConfigId::new("model"), value("opus"))]
    );
    let child = family.fixture.app.session(&family.child).unwrap();
    assert_eq!(child.backend, backend_id("work"));
    assert_eq!(child.model, Some(value("opus")));
}

#[test]
fn a_backend_change_without_a_model_sends_no_old_model() {
    let mut family = with_options();
    let child = family.child.clone();
    family
        .fixture
        .app
        .set_model(child.clone(), value("opus"))
        .unwrap();
    send(
        &mut family.fixture,
        &child,
        AgentUpdate::ConfigOptions(agent_options("opus")),
    );
    let before = set_configs(&family).len();

    apply(&mut family, settings("work", None, None));
    create_answered(&mut family, agent_options("sonnet"));

    assert_eq!(set_configs(&family).len(), before);
    let child = family.fixture.app.session(&family.child).unwrap();
    assert_eq!(child.model, None);
}

#[test]
fn a_child_whose_agent_is_still_starting_switches_to_the_new_backend() {
    let mut family = family();
    let parent = family.child.clone();
    let (child, stale) = unattached_child(&mut family.fixture, &family.project, &parent);
    family.child = child.clone();

    let outcome = apply(&mut family, settings("work", None, None));

    // The create on `claude` is forgotten and one on `work` takes its place.
    assert_eq!(outcome, ConfigOutcome::Applied);
    assert!(matches!(
        family.fixture.backend.calls().last(),
        Some(Call::NewSession { backend, .. }) if *backend == backend_id("work")
    ));
    // The answer to the forgotten create on `claude` attaches nothing.
    let _ = family
        .fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request: stale,
            session: child.clone(),
            backend_session: BackendSessionId::new("stale"),
            config: Vec::new(),
        });
    let app = &family.fixture.app;
    assert!(!app.agents.is_attached(&child));
    assert_eq!(app.session(&child).unwrap().backend_session, None);
    assert_eq!(app.session(&child).unwrap().backend, backend_id("work"));
    create_answered(&mut family, Vec::new());
    let app = &family.fixture.app;
    assert!(app.agents.is_attached(&child));
    assert_eq!(
        app.session(&child).unwrap().backend_session,
        Some(BackendSessionId::new("fresh"))
    );
}

#[test]
fn a_child_in_a_turn_keeps_the_settings_pending() {
    let mut family = family();
    let child = family.child.clone();
    orchestrate(&mut family.fixture, &child);
    let calls = family.fixture.backend.calls().len();
    let pending = settings("work", Some("opus"), None);

    let outcome = apply(&mut family, pending.clone());

    assert_eq!(outcome, ConfigOutcome::AfterTurn);
    assert_eq!(family.fixture.backend.calls().len(), calls);
    let app = &family.fixture.app;
    let session = app.session(&child).unwrap();
    assert_eq!(session.pending_settings, Some(pending.clone()));
    assert_eq!(session.backend, backend_id("claude"));
    assert_eq!(app.effective_settings(&child).unwrap(), pending);
}

#[test]
fn the_effective_settings_are_the_sessions_own_without_a_pending_change() {
    let family = with_options();

    let effective = family
        .fixture
        .app
        .effective_settings(&family.child)
        .unwrap();

    assert_eq!(effective, settings("claude", Some("sonnet"), Some("high")));
}

/// Opens a review of the child, reviewed after each unit, and returns its id.
fn open_review(family: &mut Family) -> ReviewId {
    let id = ReviewId::new();
    let review = OpenReview {
        id: id.clone(),
        from: "base".into(),
        to: "h1".into(),
        summary: "Adds the endpoint".into(),
        requested_at: 0,
        rewritten: false,
    };
    family
        .fixture
        .app
        .change_session(family.child.clone(), |reviewed| {
            reviewed.review = ReviewMode::EachUnit;
            let mut state = ReviewState::started("base".into());
            state.open(review);
            reviewed.review_state = Some(state);
        })
        .unwrap();
    id
}

/// [`family`] whose child ended its turn waiting for the user's decision on an open review.
fn waiting_at_review() -> Family {
    let mut family = family();
    let child = family.child.clone();
    finish(&mut family.fixture, &child, "Committed.");
    open_review(&mut family);
    family
        .fixture
        .app
        .set_status(child, Status::WaitingForYou)
        .unwrap();
    family
}

#[test]
fn turning_review_off_supersedes_the_open_review() {
    let mut family = family();
    let child = family.child.clone();
    let id = open_review(&mut family);

    apply(&mut family, settings("claude", None, None));

    let records = family
        .fixture
        .store
        .load_records(family.project.clone(), child.clone())
        .unwrap();
    assert!(records.contains(&TranscriptRecord::ReviewClosed {
        id,
        decision: ReviewDecision::Superseded,
        decider: Decider::User,
    }));
    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.review, ReviewMode::None);
    assert!(session.review_state.as_ref().unwrap().open.is_none());
    let reply = RecordingReply::new();
    family
        .fixture
        .app
        .call_tool(ToolCall {
            session: child,
            tool: PartiturTool::RequestReview {
                summary: "Done".into(),
            },
            reply: Arc::clone(&reply) as _,
        })
        .unwrap();
    assert_eq!(reply.answers(), [Err(REVIEWS_OFF.to_owned())]);
}

#[test]
fn turning_review_on_reads_the_start_commit() {
    let mut family = family();
    let child = family.child.clone();
    let cwd = family.fixture.app.session(&child).unwrap().cwd.clone();
    family.fixture.git.set_head(&cwd, "abc123");

    apply(
        &mut family,
        ChildSettings {
            review: ReviewMode::EachUnit,
            ..settings("claude", None, None)
        },
    );

    assert_eq!(family.fixture.git.calls(), [GitCall::Head(cwd)]);
    assert_eq!(
        family.fixture.app.session(&child).unwrap().review_state,
        None
    );
    assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());
    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.review, ReviewMode::EachUnit);
    assert_eq!(session.review_state.as_ref().unwrap().round_start, "abc123");
}

#[test]
fn turning_review_on_again_keeps_the_review_state() {
    let mut family = family();
    let child = family.child.clone();
    family
        .fixture
        .app
        .change_session(child.clone(), |reviewed| {
            reviewed.review_state = Some(ReviewState::started("base".into()));
        })
        .unwrap();

    apply(
        &mut family,
        ChildSettings {
            review: ReviewMode::AtEnd,
            ..settings("claude", None, None)
        },
    );

    assert_eq!(family.fixture.git.calls(), []);
    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.review_state.as_ref().unwrap().round_start, "base");
}

#[test]
fn the_next_prompt_carries_the_new_review_instructions() {
    let mut family = family();
    let child = family.child.clone();
    let cwd = family.fixture.app.session(&child).unwrap().cwd.clone();
    family.fixture.git.set_head(&cwd, "abc123");
    let each_unit = review_instructions(ReviewMode::EachUnit).unwrap();

    apply(
        &mut family,
        ChildSettings {
            review: ReviewMode::EachUnit,
            ..settings("claude", None, None)
        },
    );
    assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());
    finish(&mut family.fixture, &child, "Done.");
    assert!(last_prompt(&family.fixture.backend, &child).starts_with(&each_unit));
    finish(&mut family.fixture, &child, "Done.");
    assert!(!last_prompt(&family.fixture.backend, &child).starts_with(&each_unit));

    apply(&mut family, settings("claude", None, None));
    finish(&mut family.fixture, &child, "Done.");
    let off = reviews_off_note();
    assert!(last_prompt(&family.fixture.backend, &child).starts_with(&off));
    finish(&mut family.fixture, &child, "Done.");
    assert!(!last_prompt(&family.fixture.backend, &child).starts_with(&off));
    assert!(!family.fixture.app.session(&child).unwrap().review_note);
}

#[test]
fn fresh_instructions_carry_the_review_block_and_clear_the_note() {
    let mut family = family();
    let child = family.child.clone();
    family
        .fixture
        .app
        .change_session(child.clone(), |fresh| {
            fresh.instructions_injected = false;
            fresh.review_state = Some(ReviewState::started("base".into()));
        })
        .unwrap();
    let at_end = review_instructions(ReviewMode::AtEnd).unwrap();

    apply(
        &mut family,
        ChildSettings {
            review: ReviewMode::AtEnd,
            ..settings("claude", None, None)
        },
    );
    orchestrate(&mut family.fixture, &child);
    answer_files(&mut family.fixture);

    let prompt = last_prompt(&family.fixture.backend, &child);
    assert_eq!(prompt.matches(&at_end).count(), 1);
    assert!(!family.fixture.app.session(&child).unwrap().review_note);
}

#[test]
fn superseding_the_review_releases_a_queued_follow_up() {
    let mut family = waiting_at_review();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let sent = prompts(&family.fixture.backend, &child).len();
    call_send_to_child(&mut family.fixture, &parent, &child, "Also add tests").unwrap();
    assert_eq!(deferred(&family.fixture.app, &child), 1);
    assert_eq!(prompts(&family.fixture.backend, &child).len(), sent);

    apply(&mut family, settings("claude", None, None));

    assert_eq!(deferred(&family.fixture.app, &child), 0);
    let prompt = last_prompt(&family.fixture.backend, &child);
    assert!(prompt.starts_with(&reviews_off_note()), "{prompt}");
    assert!(prompt.ends_with("Also add tests"), "{prompt}");
    assert_eq!(status(&family.fixture.app, &child), Status::Running);
}

#[test]
fn superseding_the_review_leaves_the_child_idle_as_a_cancelled_question_does() {
    let mut family = waiting_at_review();
    let child = family.child.clone();
    let calls = family.fixture.backend.calls().len();

    apply(&mut family, settings("claude", None, None));

    assert_eq!(status(&family.fixture.app, &child), Status::Idle);
    assert_eq!(family.fixture.backend.calls().len(), calls);
}

#[test]
fn superseding_the_review_keeps_a_child_with_an_open_question_waiting() {
    let mut family = waiting_at_review();
    let child = family.child.clone();
    family
        .fixture
        .app
        .change_session(child.clone(), |asked| {
            asked.question = Some(QuestionId::new());
        })
        .unwrap();

    apply(&mut family, settings("claude", None, None));

    assert_eq!(status(&family.fixture.app, &child), Status::WaitingForYou);
}

#[test]
fn superseding_the_review_of_a_child_that_does_not_wait_for_you_leaves_its_status() {
    let mut family = family();
    let child = family.child.clone();
    open_review(&mut family);
    assert_eq!(status(&family.fixture.app, &child), Status::Idle);

    apply(&mut family, settings("claude", None, None));

    assert!(
        family
            .fixture
            .app
            .session(&child)
            .unwrap()
            .review_state
            .as_ref()
            .unwrap()
            .open
            .is_none()
    );
    assert_eq!(status(&family.fixture.app, &child), Status::Idle);
}

#[test]
fn superseding_the_review_keeps_a_child_at_a_gate_waiting() {
    let mut family = family();
    let child = family.child.clone();
    orchestrate(&mut family.fixture, &child);
    at_task_four(&mut family.fixture, &child);
    reach_checkpoint(&mut family.fixture, &child);
    end_with(&mut family.fixture, &child, "Task 4 is done.");
    open_review(&mut family);
    assert_eq!(status(&family.fixture.app, &child), Status::WaitingForYou);

    apply(&mut family, settings("claude", None, None));

    assert_eq!(status(&family.fixture.app, &child), Status::WaitingForYou);
}

#[test]
fn superseding_the_review_of_a_child_with_a_permission_request_waiting_waits_for_the_answer() {
    let mut family = waiting_at_review();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    call_send_to_child(&mut family.fixture, &parent, &child, "Also add tests").unwrap();
    send(&mut family.fixture, &child, read_request());
    assert_eq!(deferred(&family.fixture.app, &child), 1);
    let sent = prompts(&family.fixture.backend, &child).len();

    apply(&mut family, settings("claude", None, None));

    assert_eq!(status(&family.fixture.app, &child), Status::WaitingForYou);
    assert_eq!(deferred(&family.fixture.app, &child), 1);
    assert_eq!(prompts(&family.fixture.backend, &child).len(), sent);

    // The answer lets the pending settings apply, and the follow-up goes out.
    family
        .fixture
        .app
        .answer_permission(
            child.clone(),
            PermissionId(1),
            Some(PermissionOptionId::new("allow")),
        )
        .unwrap();

    assert_eq!(status(&family.fixture.app, &child), Status::Running);
    assert_eq!(deferred(&family.fixture.app, &child), 0);
    assert!(last_prompt(&family.fixture.backend, &child).ends_with("Also add tests"));
}

/// Lets the orchestrator propose new settings for each child as `children` suggests and
/// returns the proposal's id.
fn propose(family: &mut Family, children: Vec<(&SessionId, Suggested)>) -> ProposalId {
    let children = children
        .into_iter()
        .map(|(child, suggested)| ProposedSettings {
            child: child.clone(),
            suggested,
        })
        .collect();
    let parent = family.parent.clone();
    call_tool(
        &mut family.fixture,
        &parent,
        OrchestratorTool::ConfigureChildren(children),
    )
    .unwrap();
    let ids = settings_proposals(&family.fixture.app, &parent);
    assert_eq!(ids.len(), 1);
    ids[0].clone()
}

/// A suggestion of `backend`, `model` and `effort` where given.
fn wish(backend: Option<&str>, model: Option<&str>, effort: Option<&str>) -> Suggested {
    Suggested {
        backend: backend.map(Into::into),
        model: model.map(Into::into),
        effort: effort.map(Into::into),
        ..Suggested::default()
    }
}

/// The decision recorded on the settings proposal `id` in the orchestrator's transcript.
fn settings_decision(family: &Family, id: &ProposalId) -> Option<Decision> {
    family
        .fixture
        .app
        .loaded(&family.parent)
        .entries()
        .iter()
        .find_map(|entry| match entry {
            Entry::Settings {
                id: existing,
                decision,
                ..
            } if existing == id => Some(decision.clone()),
            _ => None,
        })
        .flatten()
}

#[test]
fn settings_rows_start_on_the_suggestion_else_the_child() {
    let mut family = with_options();
    let project = family.project.clone();
    let parent = family.parent.clone();
    let child = family.child.clone();
    let web = attached_child(&mut family.fixture, &project, &parent, "web", "Web page");
    let pending = ChildSettings {
        review: ReviewMode::AtEnd,
        ..settings("work", Some("gpt"), None)
    };
    family
        .fixture
        .app
        .change_session(web.clone(), |changed| {
            changed.pending_settings = Some(pending.clone());
        })
        .unwrap();
    let id = propose(
        &mut family,
        vec![
            (&child, wish(None, Some("opus"), None)),
            (&web, Suggested::default()),
        ],
    );

    let rows = family.fixture.app.settings_start(&parent, &id).unwrap();

    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].child, child);
    assert_eq!(rows[0].repository, repository("api"));
    assert_eq!(rows[0].title, "API endpoint");
    assert_eq!(
        rows[0].current,
        settings("claude", Some("sonnet"), Some("high"))
    );
    assert!(!rows[0].pending);
    assert!(!rows[0].in_turn);
    assert_eq!(
        rows[0].settings,
        settings("claude", Some("opus"), Some("high"))
    );
    assert_eq!(rows[0].suggested, wish(None, Some("opus"), None));
    assert_eq!(rows[0].picked, Picked::default());
    assert_eq!(rows[1].child, web);
    assert_eq!(rows[1].repository, repository("web"));
    assert_eq!(rows[1].current, pending);
    assert!(rows[1].pending);
    assert_eq!(rows[1].settings, pending);
}

#[test]
fn a_row_on_another_backend_starts_without_the_childs_model() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(&mut family, vec![(&child, wish(Some("work"), None, None))]);

    let rows = family.fixture.app.settings_start(&parent, &id).unwrap();

    assert_eq!(rows[0].settings, settings("work", None, None));

    let store = MemoryStore::new();
    store.set_default_settings(proposal_settings(None, Some(&["work/gpt-5"])));
    let mut restricted = family_on(store);
    let (parent, child) = (restricted.parent.clone(), restricted.child.clone());
    let id = propose(
        &mut restricted,
        vec![(&child, wish(Some("work"), None, None))],
    );

    let rows = restricted.fixture.app.settings_start(&parent, &id).unwrap();

    assert_eq!(rows[0].settings, settings("work", Some("gpt-5"), None));
}

#[test]
fn approving_settings_wakes_the_orchestrator() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(&mut family, vec![(&child, wish(None, Some("opus"), None))]);
    let approved = settings("claude", Some("opus"), Some("high"));

    let configured = family
        .fixture
        .app
        .approve_settings(
            parent.clone(),
            id.clone(),
            vec![(child.clone(), approved.clone())],
        )
        .unwrap();

    let expected = vec![ConfiguredChild {
        child: child.clone(),
        title: "API endpoint".into(),
        settings: approved,
        outcome: ConfigOutcome::Applied,
    }];
    assert_eq!(configured, expected);
    assert_eq!(
        last_prompt(&family.fixture.backend, &parent),
        event(&settings_prompt(&expected))
    );
    assert_eq!(
        settings_prompt(&expected),
        format!(
            "settings approved by the user\n- API endpoint · session {child} · claude · opus · high · review none · applied"
        )
    );
    assert_eq!(
        settings_decision(&family, &id),
        Some(Decision::Configured(expected))
    );
    assert_eq!(
        set_configs(&family),
        [(ConfigId::new("model"), value("opus"))]
    );
    assert!(family.fixture.app.no_proposals());
}

#[test]
fn rejecting_settings_wakes_with_the_note() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(&mut family, vec![(&child, wish(None, Some("opus"), None))]);

    family
        .fixture
        .app
        .reject_proposal(parent.clone(), id.clone(), Some("not now".into()))
        .unwrap();

    assert_eq!(
        last_prompt(&family.fixture.backend, &parent),
        event(&rejection_prompt(Some("not now")))
    );
    assert_eq!(
        settings_decision(&family, &id),
        Some(Decision::Rejected {
            note: Some("not now".into())
        })
    );
    assert!(set_configs(&family).is_empty());
    assert!(family.fixture.app.no_proposals());
}

#[test]
fn approving_refuses_an_archived_child() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(&mut family, vec![(&child, wish(None, Some("opus"), None))]);
    family
        .fixture
        .app
        .change_session(child.clone(), |archived| {
            archived.archived = Some(Archived { at: 9 });
        })
        .unwrap();

    let refused = family.fixture.app.approve_settings(
        parent.clone(),
        id.clone(),
        vec![(child.clone(), settings("claude", Some("opus"), None))],
    );

    assert!(matches!(refused, Err(AppError::Archived(archived)) if archived == child));
    assert_eq!(settings_decision(&family, &id), None);
    assert!(family.fixture.app.awaits_decision(&parent));
    assert!(set_configs(&family).is_empty());
}

#[test]
fn approving_refuses_before_applying_any_row() {
    let mut family = with_options();
    let project = family.project.clone();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let web = attached_child(&mut family.fixture, &project, &parent, "web", "Web page");
    let id = propose(&mut family, vec![(&child, wish(None, Some("opus"), None))]);
    let opus = settings("claude", Some("opus"), None);

    let stranger = family.fixture.app.approve_settings(
        parent.clone(),
        id.clone(),
        vec![(child.clone(), opus.clone()), (web.clone(), opus.clone())],
    );
    let unknown = family.fixture.app.approve_settings(
        parent.clone(),
        id.clone(),
        vec![(child.clone(), settings("gone", None, None))],
    );
    let split = family
        .fixture
        .app
        .approve_proposal(parent.clone(), id.clone(), Vec::new());

    assert!(matches!(stranger, Err(AppError::InvalidChildren(_))));
    assert!(matches!(unknown, Err(AppError::UnknownBackend(gone)) if gone == backend_id("gone")));
    assert!(matches!(split, Err(AppError::UnknownProposal(_))));
    assert_eq!(settings_decision(&family, &id), None);
    assert!(set_configs(&family).is_empty());
}

#[test]
fn approving_refuses_a_split_proposal_and_an_archived_orchestrator() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    call_tool(
        &mut family.fixture,
        &parent,
        OrchestratorTool::ProposeChildren(vec![proposed("api", "Do it", "Split")]),
    )
    .unwrap();
    let split = proposal_id(&family.fixture.app, &parent);
    let opus = settings("claude", Some("opus"), None);

    let refused = family.fixture.app.approve_settings(
        parent.clone(),
        split.clone(),
        vec![(child.clone(), opus.clone())],
    );

    assert!(matches!(refused, Err(AppError::UnknownProposal(refused)) if refused == split));
    let id = propose(&mut family, vec![(&child, wish(None, Some("opus"), None))]);
    family
        .fixture
        .app
        .change_session(parent.clone(), |archived| {
            archived.archived = Some(Archived { at: 9 });
        })
        .unwrap();
    let refused = family
        .fixture
        .app
        .approve_settings(parent.clone(), id, vec![(child, opus)]);
    assert!(matches!(refused, Err(AppError::Archived(archived)) if archived == parent));
}

#[test]
fn the_settings_prompt_names_every_outcome_and_the_agent_default() {
    let child = SessionId::new();
    let configured = |outcome| ConfiguredChild {
        child: child.clone(),
        title: "API endpoint".into(),
        settings: ChildSettings {
            review: ReviewMode::AtEnd,
            ..settings("work", None, None)
        },
        outcome,
    };

    let prompt = settings_prompt(&[
        configured(ConfigOutcome::Recorded),
        configured(ConfigOutcome::AfterTurn),
        configured(ConfigOutcome::Unchanged),
    ]);

    let line = format!(
        "- API endpoint · session {child} · work · agent default · agent default · review at_end"
    );
    assert_eq!(
        prompt,
        format!(
            "settings approved by the user\n{line} · recorded; takes effect when it next starts\n{line} · applies when its turn ends\n{line} · unchanged"
        )
    );
}

#[test]
fn a_suggested_model_keeps_the_childs_effort_only_where_it_offers_it() {
    let mut family = family();
    let child = family.child.clone();
    for model in ["haiku", "opus", "sonnet"] {
        send(
            &mut family.fixture,
            &child,
            AgentUpdate::ConfigOptions(agent_options(model)),
        );
    }
    let parent = family.parent.clone();
    let id = propose(&mut family, vec![(&child, wish(None, Some("haiku"), None))]);

    let rows = family.fixture.app.settings_start(&parent, &id).unwrap();

    assert_eq!(
        rows[0].current,
        settings("claude", Some("sonnet"), Some("high"))
    );
    assert_eq!(rows[0].settings, settings("claude", Some("haiku"), None));
    let mut draft = crate::ConfigureDraft::from_choices(rows);
    draft.set_model(&family.fixture.app, 0, Some(value("opus")));
    assert_eq!(draft.rows()[0].settings.effort, None);
    draft.set_effort(0, Some(value("high")));
    draft.set_model(&family.fixture.app, 0, Some(value("opus")));
    assert_eq!(draft.rows()[0].settings.effort, Some(value("high")));
}

#[test]
fn a_settings_row_starts_on_the_suggested_backend_only_when_it_is_configured_and_allowed() {
    let backend_of = |mut family: Family, name: &str, allowed: Option<&[&str]>| {
        let (parent, child) = (family.parent.clone(), family.child.clone());
        let id = propose(&mut family, vec![(&child, wish(Some(name), None, None))]);
        // The project's rules change after the proposal was made.
        let project = family.project.clone();
        family
            .fixture
            .app
            .settings
            .set_project(project, Ok(proposal_settings(allowed, None)));
        let rows = family.fixture.app.settings_start(&parent, &id).unwrap();
        rows[0].settings.backend.clone()
    };

    assert_eq!(backend_of(family(), "WORK", None), backend_id("work"));
    assert_eq!(backend_of(family(), "nope", None), backend_id("claude"));
    assert_eq!(
        backend_of(family(), "work", Some(&["claude"])),
        backend_id("claude")
    );
}

#[test]
fn a_suggested_effort_the_model_offers_is_the_rows_and_one_it_does_not_is_not() {
    let settings_of = |effort: &str| {
        let mut family = with_options();
        let (parent, child) = (family.parent.clone(), family.child.clone());
        let id = propose(&mut family, vec![(&child, wish(None, None, Some(effort)))]);
        let rows = family.fixture.app.settings_start(&parent, &id).unwrap();
        rows[0].settings.clone()
    };

    assert_eq!(
        settings_of("low"),
        settings("claude", Some("sonnet"), Some("low"))
    );
    assert_eq!(
        settings_of("xhigh"),
        settings("claude", Some("sonnet"), Some("high"))
    );
}

#[test]
fn a_row_on_another_backend_does_not_keep_the_childs_effort_the_model_offers() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let now = family.fixture.clock.now();
    family.fixture.app.probes.remember(
        &Machine::Local,
        &backend_id("work"),
        &agent_options("opus"),
        now,
    );
    let id = propose(
        &mut family,
        vec![(&child, wish(Some("work"), Some("opus"), None))],
    );

    let rows = family.fixture.app.settings_start(&parent, &id).unwrap();

    assert_eq!(rows[0].settings, settings("work", Some("opus"), None));
}

#[test]
fn a_child_on_the_agents_default_model_keeps_its_effort() {
    let mut family = family();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    family
        .fixture
        .app
        .change_session(child.clone(), |running| {
            running.model = None;
            running.effort = Some(value("high"));
        })
        .unwrap();
    let id = propose(&mut family, vec![(&child, Suggested::default())]);

    let rows = family.fixture.app.settings_start(&parent, &id).unwrap();

    assert_eq!(rows[0].settings, settings("claude", None, Some("high")));
}

/// Lets the orchestrator propose `opus` for the child, starts a turn of the child and
/// approves `approved` for it; returns the configured children and the wake.
fn approve_in_turn(
    family: &mut Family,
    approved: impl Fn(&App, &SessionId) -> ChildSettings,
) -> (Vec<ConfiguredChild>, String) {
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(family, vec![(&child, wish(None, Some("opus"), None))]);
    orchestrate(&mut family.fixture, &child);
    let settings = approved(&family.fixture.app, &child);
    let configured = family
        .fixture
        .app
        .approve_settings(parent.clone(), id, vec![(child, settings)])
        .unwrap();
    (configured, last_prompt(&family.fixture.backend, &parent))
}

#[test]
fn approving_for_a_child_in_a_turn_says_it_applies_after_the_turn() {
    let mut family = with_options();
    let child = family.child.clone();
    let opus = settings("claude", Some("opus"), Some("high"));

    let (configured, wake) = approve_in_turn(&mut family, |_, _| opus.clone());

    assert_eq!(configured[0].outcome, ConfigOutcome::AfterTurn);
    assert!(
        wake.ends_with("· applies when its turn ends\n</partitur-event>"),
        "{wake}"
    );
    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.pending_settings, Some(opus));
    assert_eq!(session.model, Some(value("sonnet")));
}

#[test]
fn an_unchanged_row_on_a_child_in_a_turn_records_nothing() {
    let mut family = with_options();
    let child = family.child.clone();

    let (configured, wake) = approve_in_turn(&mut family, |app, child| {
        app.effective_settings(child).unwrap()
    });

    assert_eq!(configured[0].outcome, ConfigOutcome::Unchanged);
    assert!(wake.ends_with("· unchanged\n</partitur-event>"), "{wake}");
    assert_eq!(
        family.fixture.app.session(&child).unwrap().pending_settings,
        None
    );
    assert!(set_configs(&family).is_empty());
}

#[test]
fn approving_refuses_a_child_twice() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(&mut family, vec![(&child, wish(None, Some("opus"), None))]);
    let opus = settings("claude", Some("opus"), None);

    let refused = family.fixture.app.approve_settings(
        parent.clone(),
        id.clone(),
        vec![(child.clone(), opus.clone()), (child.clone(), opus)],
    );

    assert!(
        matches!(refused, Err(AppError::InvalidChildren(reason)) if reason == format!("{child} is named twice"))
    );
    assert_eq!(settings_decision(&family, &id), None);
    assert!(family.fixture.app.awaits_decision(&parent));
    assert!(set_configs(&family).is_empty());
}

/// Lets the orchestrator propose `opus` for the child, which is in a turn already or is
/// started on one now, approves `approved` for it and ends the orchestrator's turn, so the
/// child's result goes out to it at once.
fn approved_mid_turn(family: &mut Family, approved: &ChildSettings) {
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(family, vec![(&child, wish(None, Some("opus"), None))]);
    if !family.fixture.app.in_turn(&child).unwrap() {
        orchestrate(&mut family.fixture, &child);
    }
    family
        .fixture
        .app
        .approve_settings(parent.clone(), id, vec![(child, approved.clone())])
        .unwrap();
    send(
        &mut family.fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
}

/// The position of the first backend call `wanted` picks.
fn call_index(family: &Family, wanted: impl Fn(&Call) -> bool) -> usize {
    family
        .fixture
        .backend
        .calls()
        .iter()
        .position(wanted)
        .expect("no such call")
}

/// The position of the first `SetConfig` call for the child.
fn set_config_index(family: &Family) -> usize {
    let child = family.child.clone();
    call_index(
        family,
        |call| matches!(call, Call::SetConfig { session, .. } if *session == child),
    )
}

/// The position of the first prompt to `session` that contains `text`.
fn prompt_index(family: &Family, session: &SessionId, text: &str) -> usize {
    call_index(family, |call| match call {
        Call::Prompt {
            session: prompted,
            content,
        } => {
            prompted == session
                && content
                    .iter()
                    .any(|part| matches!(part, PromptContent::Text(said) if said.contains(text)))
        }
        _ => false,
    })
}

#[test]
fn pending_settings_apply_when_the_turn_ends() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    approved_mid_turn(&mut family, &settings("claude", Some("opus"), None));
    assert!(set_configs(&family).is_empty());

    end_with(&mut family.fixture, &child, "Endpoint added.");

    assert_eq!(
        set_configs(&family),
        [(ConfigId::new("model"), value("opus"))]
    );
    assert!(set_config_index(&family) < prompt_index(&family, &parent, "child result"));
    let result = last_prompt(&family.fixture.backend, &parent);
    assert!(
        result.starts_with(&format!(
            "<partitur-event>\nchild result · api · API endpoint\nsession {child}\nsettings applied: claude · opus · agent default · review none\n"
        )),
        "{result}"
    );
    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.pending_settings, None);
    assert_eq!(session.model, Some(value("opus")));
}

#[test]
fn pending_settings_apply_before_a_queued_follow_up() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    orchestrate(&mut family.fixture, &child);
    call_send_to_child(&mut family.fixture, &parent, &child, "Also add tests").unwrap();
    assert_eq!(deferred(&family.fixture.app, &child), 1);
    approved_mid_turn(&mut family, &settings("claude", Some("opus"), Some("high")));

    end_with(&mut family.fixture, &child, "Endpoint added.");

    assert!(set_config_index(&family) < prompt_index(&family, &child, "Also add tests"));
    assert_eq!(deferred(&family.fixture.app, &child), 0);
}

#[test]
fn a_second_approval_replaces_the_pending_settings() {
    let mut family = with_options();
    let child = family.child.clone();
    approved_mid_turn(&mut family, &settings("claude", Some("opus"), Some("high")));
    approved_mid_turn(
        &mut family,
        &settings("claude", Some("haiku"), Some("high")),
    );

    end_with(&mut family.fixture, &child, "Endpoint added.");

    assert_eq!(
        set_configs(&family),
        [(ConfigId::new("model"), value("haiku"))]
    );
}

#[test]
fn a_stopped_turn_still_applies_pending_settings() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    approved_mid_turn(&mut family, &settings("claude", Some("opus"), Some("high")));

    family.fixture.app.stop_children(&parent).unwrap();
    send(
        &mut family.fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );

    assert_eq!(
        set_configs(&family),
        [(ConfigId::new("model"), value("opus"))]
    );
    let result = last_prompt(&family.fixture.backend, &parent);
    assert!(
        result.contains("\nsettings applied: claude · opus · high · review none\n"),
        "{result}"
    );
    assert!(result.contains("(turn ended: cancelled)"), "{result}");
}

#[test]
fn pending_settings_apply_at_a_gate_and_show_in_child_waits() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    orchestrate(&mut family.fixture, &child);
    at_task_four(&mut family.fixture, &child);
    reach_checkpoint(&mut family.fixture, &child);
    approved_mid_turn(&mut family, &settings("claude", Some("opus"), Some("high")));

    end_with(&mut family.fixture, &child, "Task 4 is done.");

    let wait = last_prompt(&family.fixture.backend, &parent);
    assert!(
        wait.starts_with(&format!(
            "<partitur-event>\nchild waits · api · API endpoint\nsession {child}\n{CHECKPOINT} · waits at its checkpoint\nsettings applied: claude · opus · high · review none\n"
        )),
        "{wait}"
    );
    assert_eq!(
        family.fixture.app.session(&child).unwrap().pending_settings,
        None
    );
}

#[test]
fn pending_settings_survive_a_restart_and_apply_at_load() {
    let store = MemoryStore::new();
    let mut family = family_on(store.clone());
    let (project, child) = (family.project.clone(), family.child.clone());
    let opus = settings("claude", Some("opus"), None);
    approved_mid_turn(&mut family, &opus);
    assert_eq!(saved(&store, &project, &child).pending_settings, Some(opus));

    let backend = RecordingBackend::new();
    let app = app_on(&store, &backend);

    let session = app.session(&child).unwrap();
    assert_eq!(session.model, Some(value("opus")));
    assert_eq!(session.effort, None);
    assert_eq!(session.pending_settings, None);
    assert_eq!(saved(&store, &project, &child).pending_settings, None);
    assert!(backend.calls().is_empty());
}

/// [`family`] whose child is in a turn with a review open, a follow-up of the orchestrator
/// queued and reviews turned off for it while the turn runs.
fn reviews_turned_off_mid_turn() -> Family {
    let mut family = family();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    orchestrate(&mut family.fixture, &child);
    call_send_to_child(&mut family.fixture, &parent, &child, "Also add tests").unwrap();
    open_review(&mut family);
    approved_mid_turn(&mut family, &settings("claude", None, None));
    family
}

#[test]
fn pending_settings_superseding_a_review_report_before_the_follow_up_goes_out() {
    let mut family = reviews_turned_off_mid_turn();
    let (parent, child) = (family.parent.clone(), family.child.clone());

    end_with(&mut family.fixture, &child, "Committed.");

    let result = prompt_index(&family, &parent, "child result");
    assert!(result < prompt_index(&family, &child, "Also add tests"));
    let follow_ups = prompts(&family.fixture.backend, &child)
        .iter()
        .filter(|prompt| prompt.contains("Also add tests"))
        .count();
    assert_eq!(follow_ups, 1);
    assert_eq!(deferred(&family.fixture.app, &child), 0);
    assert!(
        last_prompt(&family.fixture.backend, &parent)
            .contains("\nsettings applied: claude · agent default · agent default · review none\n")
    );
}

#[test]
fn pending_settings_superseding_a_review_in_a_stopped_turn_send_no_follow_up() {
    let mut family = reviews_turned_off_mid_turn();
    let (parent, child) = (family.parent.clone(), family.child.clone());

    family.fixture.app.stop_children(&parent).unwrap();
    send(
        &mut family.fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );

    assert_eq!(
        family.fixture.app.session(&child).unwrap().review,
        ReviewMode::None
    );
    assert_eq!(deferred(&family.fixture.app, &child), 1);
    assert!(
        !prompts(&family.fixture.backend, &child)
            .iter()
            .any(|prompt| prompt.contains("Also add tests"))
    );
}

#[test]
fn pending_settings_apply_before_a_follow_up_released_by_a_permission_answer() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    orchestrate(&mut family.fixture, &child);
    call_send_to_child(&mut family.fixture, &parent, &child, "Also add tests").unwrap();
    approved_mid_turn(&mut family, &settings("claude", Some("opus"), Some("high")));
    send(&mut family.fixture, &child, read_request());
    end_with(&mut family.fixture, &child, "Endpoint added.");
    assert!(set_configs(&family).is_empty());
    assert_eq!(deferred(&family.fixture.app, &child), 1);

    family
        .fixture
        .app
        .answer_permission(
            child.clone(),
            PermissionId(1),
            Some(PermissionOptionId::new("allow")),
        )
        .unwrap();

    assert_eq!(
        set_configs(&family),
        [(ConfigId::new("model"), value("opus"))]
    );
    assert!(set_config_index(&family) < prompt_index(&family, &child, "Also add tests"));
    assert_eq!(
        family.fixture.app.session(&child).unwrap().pending_settings,
        None
    );
}

#[test]
fn a_permission_answered_inside_a_turn_leaves_pending_settings_pending() {
    let mut family = with_options();
    let child = family.child.clone();
    orchestrate(&mut family.fixture, &child);
    approved_mid_turn(&mut family, &settings("claude", Some("opus"), Some("high")));
    send(&mut family.fixture, &child, read_request());
    assert_eq!(status(&family.fixture.app, &child), Status::WaitingForYou);

    family
        .fixture
        .app
        .answer_permission(
            child.clone(),
            PermissionId(1),
            Some(PermissionOptionId::new("allow")),
        )
        .unwrap();

    assert_eq!(status(&family.fixture.app, &child), Status::Running);
    assert!(set_configs(&family).is_empty());
    assert!(
        family
            .fixture
            .app
            .session(&child)
            .unwrap()
            .pending_settings
            .is_some()
    );
}

/// The index of the first command `wanted` in `log`.
fn position(log: &[String], wanted: &str) -> usize {
    log.iter().position(|command| command == wanted).unwrap()
}

#[test]
fn the_status_a_last_answer_restores_is_saved_before_the_pending_settings_apply() {
    let (mut family, log) = logging();
    let child = family.child.clone();
    orchestrate(&mut family.fixture, &child);
    approved_mid_turn(&mut family, &settings("work", Some("gpt"), None));
    send(&mut family.fixture, &child, read_request());
    end_with(&mut family.fixture, &child, "Endpoint added.");
    log.take();

    family
        .fixture
        .app
        .answer_permission(
            child.clone(),
            PermissionId(1),
            Some(PermissionOptionId::new("allow")),
        )
        .unwrap();

    assert_eq!(status(&family.fixture.app, &child), Status::Idle);
    assert_eq!(
        family.fixture.app.session(&child).unwrap().backend,
        backend_id("work")
    );
    let log = log.take();
    let answered = position(&log, "append PermissionAnswered");
    let notice = position(&log, "append Notice");
    let saves = log[answered..notice]
        .iter()
        .filter(|command| *command == "save sessions")
        .count();
    // Two saves lie between the answer and the first notice: the one that follows the
    // appended `PermissionAnswered` (it changes the history marks) and the one of the restored
    // status. Without either, the count is below two.
    assert!(saves >= 2, "{log:?}");
}

#[test]
fn the_status_a_closed_connection_restores_is_saved_before_the_pending_settings_apply() {
    let (mut family, log) = logging();
    let child = family.child.clone();
    orchestrate(&mut family.fixture, &child);
    approved_mid_turn(&mut family, &settings("work", Some("gpt"), None));
    send(&mut family.fixture, &child, read_request());
    end_with(&mut family.fixture, &child, "Endpoint added.");
    log.take();

    family
        .fixture
        .app
        .apply_event(BackendEvent::SessionClosed {
            session: child.clone(),
            error: SessionFailure::AgentExited,
        })
        .unwrap();

    assert_eq!(status(&family.fixture.app, &child), Status::Idle);
    assert_eq!(
        family.fixture.app.session(&child).unwrap().backend,
        backend_id("work")
    );
    let log = log.take();
    let closed = position(&log, "append Notice");
    let applied = closed + 1 + position(&log[closed + 1..], "append Notice");
    // The restored status is saved before the notice of the applied settings is written.
    assert!(
        log[closed..applied].contains(&"save sessions".to_owned()),
        "{log:?}"
    );
}

#[test]
fn pending_settings_switching_the_backend_at_a_gate_keep_the_child_waiting() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    orchestrate(&mut family.fixture, &child);
    at_task_four(&mut family.fixture, &child);
    reach_checkpoint(&mut family.fixture, &child);
    approved_mid_turn(&mut family, &settings("work", None, None));

    end_with(&mut family.fixture, &child, "Task 4 is done.");

    let app = &family.fixture.app;
    assert_eq!(app.session(&child).unwrap().backend, backend_id("work"));
    assert_eq!(status(app, &child), Status::WaitingForYou);
    assert!(app.waits_for_orchestrator(&child));
    let wait = last_prompt(&family.fixture.backend, &parent);
    assert!(
        wait.starts_with("<partitur-event>\nchild waits · api · API endpoint\n")
            && wait.contains(
                "\nsettings applied: work · agent default · agent default · review none\n"
            ),
        "{wait}"
    );
}

#[test]
fn a_backend_change_for_a_child_waiting_at_a_gate_keeps_it_waiting() {
    let mut family = with_options();
    let child = family.child.clone();
    ended_at_checkpoint(&mut family.fixture, &child);
    assert_eq!(status(&family.fixture.app, &child), Status::WaitingForYou);

    let outcome = apply(&mut family, settings("work", None, None));

    assert_eq!(outcome, ConfigOutcome::Applied);
    let app = &family.fixture.app;
    assert_eq!(app.session(&child).unwrap().backend, backend_id("work"));
    assert_eq!(status(app, &child), Status::WaitingForYou);
    assert!(app.waits_for_orchestrator(&child));
}

#[test]
fn pending_settings_that_cannot_apply_at_load_are_dropped_with_a_notice() {
    let store = MemoryStore::new();
    let mut family = family_on(store.clone());
    let (project, child) = (family.project.clone(), family.child.clone());
    approved_mid_turn(&mut family, &settings("work", None, None));

    let backend = RecordingBackend::new();
    let app = app_on(&store, &backend);

    let session = app.session(&child).unwrap();
    assert_eq!(session.backend, backend_id("claude"));
    assert_eq!(session.pending_settings, None);
    assert_eq!(saved(&store, &project, &child).pending_settings, None);
    let records = store.load_records(project, child).unwrap();
    assert_eq!(
        records.last(),
        Some(&TranscriptRecord::Notice(
            "settings not applied: backend \"work\" is not configured".into()
        ))
    );
    assert!(backend.calls().is_empty());
}

#[test]
fn a_failed_child_gets_pending_settings_recorded_without_an_agent() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    approved_mid_turn(&mut family, &settings("work", None, None));
    let calls = family.fixture.backend.calls().len();

    family
        .fixture
        .app
        .apply_event(BackendEvent::SessionClosed {
            session: child.clone(),
            error: SessionFailure::AgentExited,
        })
        .unwrap();

    let app = &family.fixture.app;
    let session = app.session(&child).unwrap();
    assert_eq!(session.status, Status::Failed);
    assert_eq!(session.backend, backend_id("work"));
    assert_eq!(session.backend_session, None);
    assert_eq!(session.pending_settings, None);
    assert!(
        !family.fixture.backend.calls()[calls..]
            .iter()
            .any(|call| matches!(call, Call::NewSession { .. })),
        "no agent may start"
    );
    let result = last_prompt(&family.fixture.backend, &parent);
    assert!(
        result.contains("\nsettings applied: work · agent default · agent default · review none\n")
            && result.contains("(failed: "),
        "{result}"
    );
}

#[test]
fn pending_settings_apply_before_a_follow_up_released_by_a_connection_loss() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    orchestrate(&mut family.fixture, &child);
    call_send_to_child(&mut family.fixture, &parent, &child, "Also add tests").unwrap();
    approved_mid_turn(&mut family, &settings("claude", Some("opus"), Some("high")));
    send(&mut family.fixture, &child, read_request());
    end_with(&mut family.fixture, &child, "Endpoint added.");
    assert_eq!(deferred(&family.fixture.app, &child), 1);

    family
        .fixture
        .app
        .apply_event(BackendEvent::SessionClosed {
            session: child.clone(),
            error: SessionFailure::AgentExited,
        })
        .unwrap();

    assert_eq!(deferred(&family.fixture.app, &child), 0);
    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.pending_settings, None);
    assert_eq!(session.model, Some(value("opus")));
}

#[test]
fn pending_settings_of_a_child_whose_agent_fails_to_start_are_recorded() {
    let mut family = family();
    let (project, parent) = (family.project.clone(), family.parent.clone());
    let (child, request) = unattached_child(&mut family.fixture, &project, &parent);
    family
        .fixture
        .app
        .change_session(child.clone(), |pending| {
            pending.pending_settings = Some(settings("work", None, None));
        })
        .unwrap();
    let calls = family.fixture.backend.calls().len();

    family
        .fixture
        .app
        .apply_event(BackendEvent::RequestFailed {
            request,
            session: child.clone(),
            error: SessionFailure::RequestFailed("boom".into()),
        })
        .unwrap();

    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.status, Status::Failed);
    assert_eq!(session.backend, backend_id("work"));
    assert_eq!(session.pending_settings, None);
    assert_eq!(family.fixture.backend.calls().len(), calls);
}

#[test]
fn the_applied_line_waits_for_the_next_report_that_goes_out() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    orchestrate(&mut family.fixture, &child);
    open_review(&mut family);
    let opus = ChildSettings {
        review: ReviewMode::EachUnit,
        ..settings("claude", Some("opus"), Some("high"))
    };
    approved_mid_turn(&mut family, &opus);
    let before = prompts(&family.fixture.backend, &parent).len();

    end_with(&mut family.fixture, &child, "Committed.");

    assert_eq!(
        set_configs(&family),
        [(ConfigId::new("model"), value("opus"))]
    );
    assert_eq!(prompts(&family.fixture.backend, &parent).len(), before);
    family.fixture.app.approve_review(child.clone()).unwrap();
    end_with(&mut family.fixture, &child, "Continued.");
    let result = last_prompt(&family.fixture.backend, &parent);
    assert!(
        result.contains("\nsettings applied: claude · opus · high · review each_unit\n")
            && result.ends_with("\nContinued.\n</child-message>\n</partitur-event>"),
        "{result}"
    );
}

#[test]
fn a_card_whose_child_was_deleted_can_only_be_rejected() {
    let mut family = family();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(&mut family, vec![(&child, wish(None, None, None))]);
    let kept = family
        .fixture
        .app
        .sessions
        .all()
        .iter()
        .filter(|kept| kept.id != child)
        .cloned()
        .collect();
    family.fixture.app.sessions.replace(kept);

    let rows = family.fixture.app.settings_start(&parent, &id).unwrap();
    assert!(rows.is_empty());
    let refused = family
        .fixture
        .app
        .approve_settings(parent.clone(), id.clone(), Vec::new());

    assert!(
        matches!(refused, Err(AppError::InvalidChildren(reason)) if reason == "no child left to configure")
    );
    assert_eq!(settings_decision(&family, &id), None);
    family
        .fixture
        .app
        .reject_proposal(parent, id.clone(), None)
        .unwrap();
    assert_eq!(
        settings_decision(&family, &id),
        Some(Decision::Rejected { note: None })
    );
}

/// Lets the orchestrator propose new settings for each child as `children` suggests, besides
/// the proposals it made before, and returns the new proposal's id.
fn propose_another(family: &mut Family, children: Vec<(&SessionId, Suggested)>) -> ProposalId {
    let parent = family.parent.clone();
    let before = settings_proposals(&family.fixture.app, &parent);
    let children = children
        .into_iter()
        .map(|(child, suggested)| ProposedSettings {
            child: child.clone(),
            suggested,
        })
        .collect();
    call_tool(
        &mut family.fixture,
        &parent,
        OrchestratorTool::ConfigureChildren(children),
    )
    .unwrap();
    settings_proposals(&family.fixture.app, &parent)
        .into_iter()
        .find(|id| !before.contains(id))
        .unwrap()
}

/// The undecided settings proposals of `session`, in no particular order.
fn settings_proposals(app: &App, session: &SessionId) -> Vec<ProposalId> {
    app.undecided.settings_of(session)
}

#[test]
fn two_open_cards_for_one_child_keep_each_others_changes() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let first = propose_another(&mut family, vec![(&child, wish(None, Some("opus"), None))]);
    let second = propose_another(
        &mut family,
        vec![(
            &child,
            Suggested {
                review: Some(ReviewMode::AtEnd),
                ..Suggested::default()
            },
        )],
    );
    let app = &family.fixture.app;
    let one = crate::ConfigureDraft::from_choices(app.settings_start(&parent, &first).unwrap());
    let mut two =
        crate::ConfigureDraft::from_choices(app.settings_start(&parent, &second).unwrap());

    family
        .fixture
        .app
        .approve_settings(parent.clone(), first, one.choices())
        .unwrap();
    let fresh = family.fixture.app.settings_start(&parent, &second).unwrap();
    two.refresh(&fresh);
    family
        .fixture
        .app
        .approve_settings(parent, second, two.choices())
        .unwrap();

    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.model, Some(value("opus")));
    assert_eq!(session.effort, Some(value("high")));
    assert_eq!(session.review, ReviewMode::AtEnd);
}

#[test]
fn a_card_keeps_the_childs_own_model_changed_while_it_is_open() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(
        &mut family,
        vec![(
            &child,
            Suggested {
                review: Some(ReviewMode::AtEnd),
                ..Suggested::default()
            },
        )],
    );
    let rows = family.fixture.app.settings_start(&parent, &id).unwrap();
    let mut draft = crate::ConfigureDraft::from_choices(rows);
    family
        .fixture
        .app
        .set_model(child.clone(), value("opus"))
        .unwrap();

    let fresh = family.fixture.app.settings_start(&parent, &id).unwrap();
    draft.refresh(&fresh);

    assert_eq!(draft.rows()[0].settings.model, Some(value("opus")));
    assert_eq!(draft.rows()[0].settings.review, ReviewMode::AtEnd);
}

#[test]
fn a_backend_switch_leaves_a_child_whose_turn_ended_idle() {
    let mut family = with_options();
    let child = family.child.clone();
    finish(&mut family.fixture, &child, "Done.");
    assert_eq!(status(&family.fixture.app, &child), Status::Idle);

    let outcome = apply(&mut family, settings("work", None, None));

    assert_eq!(outcome, ConfigOutcome::Applied);
    let app = &family.fixture.app;
    assert_eq!(app.session(&child).unwrap().backend, backend_id("work"));
    assert_eq!(status(app, &child), Status::Idle);
}

#[test]
fn a_backend_switch_keeps_a_failed_child_failed() {
    let mut family = with_options();
    let child = family.child.clone();
    family
        .fixture
        .app
        .set_status(child.clone(), Status::Failed)
        .unwrap();

    let outcome = apply(&mut family, settings("work", None, None));

    assert_eq!(outcome, ConfigOutcome::Applied);
    let app = &family.fixture.app;
    assert_eq!(app.session(&child).unwrap().backend, backend_id("work"));
    assert_eq!(status(app, &child), Status::Failed);
}

#[test]
fn pending_settings_that_cannot_apply_at_turn_end_are_dropped_with_a_notice() {
    let mut family = with_options();
    let (project, child) = (family.project.clone(), family.child.clone());
    orchestrate(&mut family.fixture, &child);
    family
        .fixture
        .app
        .change_session(child.clone(), |pending| {
            pending.pending_settings = Some(settings("gone", None, None));
        })
        .unwrap();

    end_with(&mut family.fixture, &child, "Endpoint added.");

    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.pending_settings, None);
    assert_eq!(session.backend, backend_id("claude"));
    let records = family.fixture.store.load_records(project, child).unwrap();
    assert!(records.contains(&TranscriptRecord::Notice(
        "settings not applied: backend \"gone\" is not configured".into()
    )));
}

#[test]
fn a_card_whose_child_was_archived_drops_its_row() {
    let mut family = family();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(&mut family, vec![(&child, wish(None, None, None))]);
    family
        .fixture
        .app
        .change_session(child, |archived| {
            archived.archived = Some(Archived { at: 9 });
        })
        .unwrap();

    let rows = family.fixture.app.settings_start(&parent, &id).unwrap();

    assert!(rows.is_empty());
}

#[test]
fn the_env_view_shows_the_pending_settings() {
    let mut family = with_options();
    let child = family.child.clone();
    select(
        &mut family.fixture.app,
        &family.fixture.store.clone(),
        child.clone(),
    );
    assert_eq!(family.fixture.app.env_view().unwrap().pending, None);

    approved_mid_turn(
        &mut family,
        &ChildSettings {
            review: ReviewMode::AtEnd,
            ..settings("work", Some("gpt"), None)
        },
    );

    assert_eq!(
        family.fixture.app.env_view().unwrap().pending.as_deref(),
        Some("pending: work · gpt · agent default · review at_end · applies when its turn ends")
    );
}

#[test]
fn a_model_or_effort_the_user_picks_by_hand_replaces_the_pending_one() {
    let mut family = with_options();
    let child = family.child.clone();
    let opus = ChildSettings {
        review: ReviewMode::AtEnd,
        ..settings("claude", Some("opus"), Some("high"))
    };
    approved_mid_turn(&mut family, &opus);

    family
        .fixture
        .app
        .set_model(child.clone(), value("haiku"))
        .unwrap();
    family
        .fixture
        .app
        .set_effort(child.clone(), value("low"))
        .unwrap();

    assert_eq!(
        family.fixture.app.session(&child).unwrap().pending_settings,
        Some(ChildSettings {
            review: ReviewMode::AtEnd,
            ..settings("claude", Some("haiku"), Some("low"))
        })
    );
}

#[test]
fn a_model_picked_by_hand_changes_neither_the_pending_effort_nor_the_recorded_one() {
    let mut family = with_options();
    let child = family.child.clone();
    approved_mid_turn(&mut family, &settings("claude", Some("opus"), Some("high")));
    let effort = family.fixture.app.session(&child).unwrap().effort.clone();
    assert!(effort.is_some());

    family
        .fixture
        .app
        .set_model(child.clone(), value("haiku"))
        .unwrap();

    let changed = family.fixture.app.session(&child).unwrap();
    assert_eq!(
        changed.pending_settings,
        Some(settings("claude", Some("haiku"), Some("high")))
    );
    assert_eq!(changed.model, Some(value("haiku")));
    assert_eq!(changed.effort, effort);
}

#[test]
fn an_effort_picked_by_hand_changes_neither_the_pending_model_nor_the_recorded_one() {
    let mut family = with_options();
    let child = family.child.clone();
    approved_mid_turn(&mut family, &settings("claude", Some("opus"), Some("high")));
    let model = family.fixture.app.session(&child).unwrap().model.clone();
    assert!(model.is_some());

    family
        .fixture
        .app
        .set_effort(child.clone(), value("low"))
        .unwrap();

    let changed = family.fixture.app.session(&child).unwrap();
    assert_eq!(
        changed.pending_settings,
        Some(settings("claude", Some("opus"), Some("low")))
    );
    assert_eq!(changed.effort, Some(value("low")));
    assert_eq!(changed.model, model);
}

#[test]
fn an_effort_picked_by_hand_leaves_pending_settings_for_another_backend_alone() {
    let mut family = with_options();
    let child = family.child.clone();
    let work = settings("work", Some("gpt"), Some("max"));
    approved_mid_turn(&mut family, &work);

    family
        .fixture
        .app
        .set_effort(child.clone(), value("low"))
        .unwrap();

    assert_eq!(
        family.fixture.app.session(&child).unwrap().pending_settings,
        Some(work)
    );
}

#[test]
fn a_backend_the_user_picks_by_hand_replaces_the_pending_one() {
    let mut family = with_options();
    let child = family.child.clone();
    family
        .fixture
        .app
        .change_session(child.clone(), |pending| {
            pending.pending_settings = Some(ChildSettings {
                review: ReviewMode::AtEnd,
                ..settings("claude", Some("opus"), Some("high"))
            });
        })
        .unwrap();

    family
        .fixture
        .app
        .switch_backend(child.clone(), backend_id("work"))
        .unwrap();

    assert_eq!(
        family.fixture.app.session(&child).unwrap().pending_settings,
        Some(ChildSettings {
            review: ReviewMode::AtEnd,
            ..settings("work", None, None)
        })
    );
}

#[test]
fn a_model_picked_by_hand_leaves_pending_settings_for_another_backend_alone() {
    let mut family = with_options();
    let child = family.child.clone();
    let work = settings("work", Some("gpt"), None);
    approved_mid_turn(&mut family, &work);

    family
        .fixture
        .app
        .set_model(child.clone(), value("haiku"))
        .unwrap();

    assert_eq!(
        family.fixture.app.session(&child).unwrap().pending_settings,
        Some(work)
    );
}

/// The sessions and backends of the `new_session` calls that started no session of the app,
/// each with its folder and role: the probes.
fn probe_creates(family: &Family) -> Vec<(SessionId, String, MachinePath, ToolRole)> {
    family
        .fixture
        .backend
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            Call::NewSession {
                session,
                backend,
                cwd,
                role,
                ..
            } if family.fixture.app.session(&session).is_err() => {
                Some((session, backend.as_str().to_owned(), cwd, role))
            }
            _ => None,
        })
        .collect()
}

/// The sessions the backend was told to close.
fn closed(family: &Family) -> Vec<SessionId> {
    family
        .fixture
        .backend
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            Call::CloseSession { session } => Some(session),
            _ => None,
        })
        .collect()
}

#[test]
fn a_settings_cards_rows_want_their_model_lists_until_the_proposal_is_decided() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(&mut family, vec![(&child, wish(Some("work"), None, None))]);
    let rows = family.fixture.app.settings_start(&parent, &id).unwrap();
    assert!(probe_creates(&family).is_empty());

    family
        .fixture
        .app
        .sync_settings_rows(&parent, &id, &rows)
        .unwrap();

    let probes = probe_creates(&family);
    assert_eq!(probes.len(), 1);
    let (probe, backend, cwd, role) = &probes[0];
    assert_eq!(backend, "work");
    assert!(cwd.as_path().ends_with("api"), "{cwd:?}");
    assert_eq!(*role, ToolRole::Plain);

    family
        .fixture
        .app
        .reject_proposal(parent, id, None)
        .unwrap();

    assert_eq!(closed(&family), std::slice::from_ref(probe));
}

#[test]
fn what_a_dropped_probe_still_reports_is_refused_as_that_of_a_deleted_session() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(&mut family, vec![(&child, wish(Some("work"), None, None))]);
    let rows = family.fixture.app.settings_start(&parent, &id).unwrap();
    family
        .fixture
        .app
        .sync_settings_rows(&parent, &id, &rows)
        .unwrap();
    let (probe, backend, _, _) = probe_creates(&family).remove(0);
    let request = family
        .fixture
        .backend
        .calls()
        .iter()
        .find_map(|call| match call {
            Call::NewSession {
                request, session, ..
            } if *session == probe => Some(*request),
            _ => None,
        })
        .unwrap();
    family
        .fixture
        .app
        .reject_proposal(parent, id, None)
        .unwrap();
    assert_eq!(closed(&family), std::slice::from_ref(&probe));
    let calls = family.fixture.backend.calls().len();

    family
        .fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: probe.clone(),
            backend_session: crate::ids::BackendSessionId::new("late"),
            config: agent_options("opus"),
        })
        .unwrap();
    family
        .fixture
        .app
        .apply_event(BackendEvent::SessionClosed {
            session: probe,
            error: SessionFailure::AgentExited,
        })
        .unwrap();

    assert_eq!(family.fixture.backend.calls().len(), calls);
    let work = crate::app::test_support::backend_id(&backend);
    assert!(
        family
            .fixture
            .app
            .cached_models(&Machine::Local, &work)
            .is_none()
    );
}

#[test]
fn a_settings_card_row_on_a_backend_whose_lists_are_known_wants_nothing() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(&mut family, vec![(&child, wish(None, Some("opus"), None))]);
    let rows = family.fixture.app.settings_start(&parent, &id).unwrap();
    let mut on_sonnet = rows.clone();
    on_sonnet[0].settings.model = Some(value("sonnet"));

    family
        .fixture
        .app
        .sync_settings_rows(&parent, &id, &on_sonnet)
        .unwrap();

    assert!(probe_creates(&family).is_empty());
}

/// Lets the orchestrator propose new settings for the child as `suggested` says, through its
/// tool, and returns the proposal's id, read from its transcript.
fn propose_settings_through_the_tool(family: &mut Family, suggested: Suggested) -> ProposalId {
    let (parent, child) = (family.parent.clone(), family.child.clone());
    call_tool(
        &mut family.fixture,
        &parent,
        OrchestratorTool::ConfigureChildren(vec![ProposedSettings { child, suggested }]),
    )
    .unwrap();
    let pending: Vec<ProposalId> = family
        .fixture
        .app
        .loaded(&parent)
        .pending_settings_proposals()
        .map(|(id, _)| id.clone())
        .collect();
    assert_eq!(pending.len(), 1);
    pending[0].clone()
}

/// The undecided proposal of children of the orchestrator, read from its transcript.
fn the_proposal_of_children(family: &Family) -> ProposalId {
    let pending: Vec<ProposalId> = family
        .fixture
        .app
        .loaded(&family.parent)
        .pending_proposals()
        .map(|(id, _)| id.clone())
        .collect();
    assert_eq!(pending.len(), 1);
    pending[0].clone()
}

#[test]
fn a_settings_proposal_leaves_the_undecided_proposal_of_children() {
    let mut family = with_options();
    let parent = family.parent.clone();
    select(
        &mut family.fixture.app,
        &family.fixture.store,
        parent.clone(),
    );
    family.fixture.app.submit_prompt("Plan it").unwrap();
    call_propose(&mut family.fixture, &parent, two_children()).unwrap();
    let children = the_proposal_of_children(&family);

    let settings = propose_settings_through_the_tool(&mut family, wish(None, Some("opus"), None));

    assert_eq!(decision(&family.fixture.app, &parent, &children), None);
    assert_eq!(settings_decision(&family, &settings), None);
    assert_eq!(the_proposal_of_children(&family), children);
}

#[test]
fn a_proposal_of_children_leaves_the_undecided_settings_proposal_and_it_still_holds_the_turn() {
    let mut family = with_options();
    let parent = family.parent.clone();
    select(
        &mut family.fixture.app,
        &family.fixture.store,
        parent.clone(),
    );
    family.fixture.app.submit_prompt("Plan it").unwrap();
    let settings = propose_settings_through_the_tool(&mut family, wish(None, Some("opus"), None));
    call_propose(&mut family.fixture, &parent, two_children()).unwrap();
    let older = the_proposal_of_children(&family);

    call_propose(
        &mut family.fixture,
        &parent,
        vec![proposed("api", "Add the endpoint and its docs", "API")],
    )
    .unwrap();

    assert_eq!(
        decision(&family.fixture.app, &parent, &older),
        Some(Decision::Superseded)
    );
    assert_eq!(settings_decision(&family, &settings), None);
    // The children are decided, and the settings proposal alone holds the orchestrator.
    let newer = the_proposal_of_children(&family);
    family
        .fixture
        .app
        .reject_proposal(parent.clone(), newer, None)
        .unwrap();
    send(
        &mut family.fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(status(&family.fixture.app, &parent), Status::Running);
    send(
        &mut family.fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(status(&family.fixture.app, &parent), Status::WaitingForYou);
    assert_eq!(settings_decision(&family, &settings), None);
}

/// An orchestrator that ended its turn with an open question, an undecided proposal of
/// children when `children` says so and an undecided settings proposal when `settings` says
/// so; the user then rejects the settings proposal when `reject_settings` says so, else the
/// proposal of children. The question parks the orchestrator, so the wake the decision sends
/// waits. Returns its status and how many prompts wait for it.
fn status_after_rejecting_while_asked(
    children: bool,
    settings: bool,
    reject_settings: bool,
) -> (Status, usize) {
    let mut family = with_options();
    let parent = family.parent.clone();
    select(
        &mut family.fixture.app,
        &family.fixture.store,
        parent.clone(),
    );
    family.fixture.app.submit_prompt("Plan it").unwrap();
    let settings = settings
        .then(|| propose_settings_through_the_tool(&mut family, wish(None, Some("opus"), None)));
    if children {
        call_propose(&mut family.fixture, &parent, two_children()).unwrap();
    }
    crate::app::test_support::ask_merge_or_pr(&mut family.fixture, &parent);
    send(
        &mut family.fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(status(&family.fixture.app, &parent), Status::WaitingForYou);
    let decided = if reject_settings {
        settings.unwrap()
    } else {
        the_proposal_of_children(&family)
    };

    family
        .fixture
        .app
        .reject_proposal(parent.clone(), decided, None)
        .unwrap();

    (
        status(&family.fixture.app, &parent),
        deferred(&family.fixture.app, &parent),
    )
}

#[test]
fn rejecting_the_last_undecided_proposal_of_children_keeps_an_asking_orchestrator_waiting() {
    let (status, waiting) = status_after_rejecting_while_asked(true, false, false);

    assert_eq!(status, Status::WaitingForYou);
    assert_eq!(waiting, 1);
}

#[test]
fn rejecting_a_proposal_of_children_beside_an_undecided_settings_proposal_keeps_waiting() {
    let (status, waiting) = status_after_rejecting_while_asked(true, true, false);

    assert_eq!(status, Status::WaitingForYou);
    assert_eq!(waiting, 1);
}

#[test]
fn rejecting_the_last_undecided_settings_proposal_keeps_an_asking_orchestrator_waiting() {
    let (status, waiting) = status_after_rejecting_while_asked(false, true, true);

    assert_eq!(status, Status::WaitingForYou);
    assert_eq!(waiting, 1);
}

#[test]
fn rejecting_a_settings_proposal_beside_an_undecided_proposal_of_children_keeps_waiting() {
    let (status, waiting) = status_after_rejecting_while_asked(true, true, true);

    assert_eq!(status, Status::WaitingForYou);
    assert_eq!(waiting, 1);
}

/// The app of `family` started anew over its store; the folder of the project goes with it.
fn restarted(family: Family) -> (Fixture, tempfile::TempDir) {
    let Family { dir, fixture, .. } = family;
    let backends = ["claude", "work"]
        .into_iter()
        .map(|name| BackendInfo {
            id: backend_id(name),
            name: name.into(),
            command: format!("agent-{name}"),
        })
        .collect();
    let restarted = fixture_on(fixture.store.clone(), backends, backend_id("claude"));
    drop(fixture);
    (restarted, dir)
}

#[test]
fn a_settings_proposal_survives_a_restart_with_its_card_and_holds_the_orchestrator() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(&mut family, vec![(&child, wish(Some("work"), None, None))]);
    let (mut restarted, _dir) = restarted(family);
    select(&mut restarted.app, &restarted.store, parent.clone());

    // The card of the restored proposal wants its rows' model lists.
    let rows = restarted.app.settings_start(&parent, &id).unwrap();
    restarted
        .app
        .sync_settings_rows(&parent, &id, &rows)
        .unwrap();
    let probes = restarted
        .backend
        .calls()
        .into_iter()
        .filter(|call| matches!(call, Call::NewSession { session, .. } if restarted.app.session(session).is_err()))
        .count();
    assert_eq!(probes, 1);

    // A prompt supersedes no settings proposal, and the turn it starts ends waiting for you.
    restarted.app.submit_prompt("Go on").unwrap();
    restarted
        .app
        .apply_event(BackendEvent::SessionLoaded {
            request: crate::app::tests::load_request(&restarted.backend),
            session: parent.clone(),
            config: Vec::new(),
        })
        .unwrap();
    send(
        &mut restarted,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    assert_eq!(status(&restarted.app, &parent), Status::WaitingForYou);
}

#[test]
fn deleting_a_session_with_an_undecided_settings_proposal_leaves_nothing() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    propose(&mut family, vec![(&child, wish(Some("work"), None, None))]);

    family.fixture.app.delete(parent.clone(), &[]).unwrap();

    assert!(!family.fixture.app.holds_anything_for(&parent));
    assert!(!family.fixture.app.holds_anything_for(&child));
}

#[test]
fn a_settings_card_of_an_orchestrator_in_a_closed_project_wants_nothing() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(&mut family, vec![(&child, wish(Some("work"), None, None))]);
    let rows = family.fixture.app.settings_start(&parent, &id).unwrap();
    family
        .fixture
        .app
        .sync_settings_rows(&parent, &id, &rows)
        .unwrap();
    assert_eq!(family.fixture.app.settings_card_demand().len(), 1);

    family
        .fixture
        .app
        .close_project(family.project.clone())
        .unwrap();

    assert_eq!(family.fixture.app.settings_card_demand(), Vec::new());
}

#[test]
fn deleting_an_orchestrator_with_a_shown_settings_card_leaves_nothing() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(&mut family, vec![(&child, wish(Some("work"), None, None))]);
    let rows = family.fixture.app.settings_start(&parent, &id).unwrap();
    family
        .fixture
        .app
        .sync_settings_rows(&parent, &id, &rows)
        .unwrap();
    assert!(family.fixture.app.settings_cards.holds(&parent));

    family.fixture.app.delete(parent.clone(), &[]).unwrap();

    assert!(!family.fixture.app.holds_anything_for(&parent));
}

#[test]
fn syncing_the_rows_of_a_proposal_that_is_not_undecided_is_refused() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(&mut family, vec![(&child, wish(Some("work"), None, None))]);
    let rows = family.fixture.app.settings_start(&parent, &id).unwrap();
    family
        .fixture
        .app
        .reject_proposal(parent.clone(), id.clone(), None)
        .unwrap();

    let refused = family.fixture.app.sync_settings_rows(&parent, &id, &rows);

    assert!(matches!(refused, Err(AppError::UnknownProposal(ref unknown)) if *unknown == id));
    assert!(probe_creates(&family).is_empty());
    let unknown = family
        .fixture
        .app
        .sync_settings_rows(&SessionId::new(), &id, &rows);
    assert!(matches!(unknown, Err(AppError::UnknownSession(_))));
}

/// Starts a turn of the child as its orchestrator would and lets it end with `answer`, then
/// ends the orchestrator's turn the result started.
fn another_turn_ends(family: &mut Family, answer: &str) {
    let (parent, child) = (family.parent.clone(), family.child.clone());
    orchestrate(&mut family.fixture, &child);
    end_with(&mut family.fixture, &child, answer);
    send(
        &mut family.fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
}

#[test]
fn the_applied_line_goes_out_with_one_result_only() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    approved_mid_turn(&mut family, &settings("claude", Some("opus"), None));
    end_with(&mut family.fixture, &child, "Endpoint added.");
    assert!(
        last_prompt(&family.fixture.backend, &parent).contains("\nsettings applied: "),
        "the first result names the settings"
    );
    send(
        &mut family.fixture,
        &parent,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    another_turn_ends(&mut family, "Tests added.");

    let second = last_prompt(&family.fixture.backend, &parent);
    assert!(
        second.ends_with("\nTests added.\n</child-message>\n</partitur-event>"),
        "{second}"
    );
    assert!(!second.contains("settings applied"), "{second}");
}

#[test]
fn a_result_that_could_not_go_out_leaves_the_applied_line_for_the_next_one() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    approved_mid_turn(&mut family, &settings("claude", Some("opus"), None));
    send(
        &mut family.fixture,
        &child,
        AgentUpdate::AgentText("Endpoint added.".into()),
    );
    // The settings go to the child first; the result to the parent cannot be queued.
    family.fixture.backend.fail_call_after(1);

    let failed = family.fixture.app.apply_event(BackendEvent::Update {
        session: child.clone(),
        update: AgentUpdate::TurnEnded(StopReason::EndTurn),
    });

    assert!(matches!(failed, Err(AppError::Backend(_))), "{failed:?}");

    another_turn_ends(&mut family, "Tests added.");

    let result = last_prompt(&family.fixture.backend, &parent);
    assert!(
        result.contains("\nsettings applied: claude · opus · agent default · review none\n")
            && result.ends_with("\nTests added.\n</child-message>\n</partitur-event>"),
        "{result}"
    );
}

#[test]
fn deleting_a_family_forgets_the_line_of_applied_settings_its_child_kept() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    orchestrate(&mut family.fixture, &child);
    open_review(&mut family);
    let opus = ChildSettings {
        review: ReviewMode::EachUnit,
        ..settings("claude", Some("opus"), Some("high"))
    };
    approved_mid_turn(&mut family, &opus);
    // The review holds the result back, so the line waits for the next one.
    end_with(&mut family.fixture, &child, "Committed.");
    let before = prompts(&family.fixture.backend, &parent).len();

    assert!(family.fixture.app.holds_anything_for(&child));

    family.fixture.app.delete(parent.clone(), &[]).unwrap();

    assert!(!family.fixture.app.holds_anything_for(&child));
    assert!(!family.fixture.app.holds_anything_for(&parent));
    assert_eq!(prompts(&family.fixture.backend, &parent).len(), before);
}

// What the move of the settings card and of applying settings could change: the order of
// the checks of an approval, the order of the effects of applying, and the conditions that
// decide between them.

/// [`with_options`] with a second attached child `web` in `web` whose agent reported the
/// options of `sonnet`, and a proposal of settings for both children that suggests `opus`.
fn with_two_children() -> (Family, SessionId, ProposalId) {
    let mut family = with_options();
    let (project, parent, child) = (
        family.project.clone(),
        family.parent.clone(),
        family.child.clone(),
    );
    let web = attached_child(&mut family.fixture, &project, &parent, "web", "Web page");
    send(
        &mut family.fixture,
        &web,
        AgentUpdate::ConfigOptions(agent_options("sonnet")),
    );
    let id = propose(
        &mut family,
        vec![
            (&child, wish(None, Some("opus"), None)),
            (&web, wish(None, Some("opus"), None)),
        ],
    );
    (family, web, id)
}

fn approve(
    family: &mut Family,
    id: &ProposalId,
    rows: Vec<(SessionId, ChildSettings)>,
) -> Result<Vec<ConfiguredChild>, AppError> {
    let parent = family.parent.clone();
    family
        .fixture
        .app
        .approve_settings(parent, id.clone(), rows)
}

/// The reason an approval was refused as invalid children.
fn invalid_children(result: Result<Vec<ConfiguredChild>, AppError>) -> String {
    match result {
        Err(AppError::InvalidChildren(reason)) => reason,
        other => panic!("not refused as invalid children: {other:?}"),
    }
}

#[test]
fn approving_answers_an_unknown_orchestrator_before_anything_else() {
    let mut family = with_options();
    let child = family.child.clone();
    let stranger = SessionId::new();

    let refused = family.fixture.app.approve_settings(
        stranger.clone(),
        ProposalId::new(),
        vec![(child, settings("gone", None, None))],
    );

    assert!(matches!(refused, Err(AppError::UnknownSession(unknown)) if unknown == stranger));
}

#[test]
fn approving_refuses_an_archived_orchestrator_before_the_proposal_and_the_rows() {
    let mut family = with_options();
    let parent = family.parent.clone();
    family
        .fixture
        .app
        .change_session(parent.clone(), |archived| {
            archived.archived = Some(Archived { at: 9 });
        })
        .unwrap();

    let refused =
        family
            .fixture
            .app
            .approve_settings(parent.clone(), ProposalId::new(), Vec::new());

    assert!(matches!(refused, Err(AppError::Archived(archived)) if archived == parent));
}

#[test]
fn approving_refuses_an_unknown_proposal_before_looking_at_the_rows() {
    let mut family = with_options();
    let parent = family.parent.clone();
    let unknown = ProposalId::new();

    let refused = family
        .fixture
        .app
        .approve_settings(parent, unknown.clone(), Vec::new());

    assert!(matches!(refused, Err(AppError::UnknownProposal(refused)) if refused == unknown));
}

#[test]
fn approving_refuses_a_child_the_proposal_does_not_name_before_anything_else_about_it() {
    let (mut family, web, id) = with_two_children();
    let child = family.child.clone();
    let stranger = SessionId::new();
    let other = propose_another(&mut family, vec![(&child, wish(None, None, None))]);
    family
        .fixture
        .app
        .change_session(web.clone(), |archived| {
            archived.archived = Some(Archived { at: 9 });
        })
        .unwrap();

    // Not a session at all, on a backend that is not configured.
    let unknown = invalid_children(approve(
        &mut family,
        &other,
        vec![(stranger.clone(), settings("gone", None, None))],
    ));
    // An archived session of the project, on a backend that is not configured.
    let archived = invalid_children(approve(
        &mut family,
        &other,
        vec![(web.clone(), settings("gone", None, None))],
    ));

    assert_eq!(unknown, format!("{stranger} is not in the proposal"));
    assert_eq!(archived, format!("{web} is not in the proposal"));
    assert_eq!(settings_decision(&family, &id), None);
}

#[test]
fn approving_names_a_child_twice_before_checking_the_backend_of_its_second_row() {
    let (mut family, _, id) = with_two_children();
    let child = family.child.clone();

    let refused = invalid_children(approve(
        &mut family,
        &id,
        vec![
            (child.clone(), settings("claude", Some("opus"), None)),
            (child.clone(), settings("gone", None, None)),
        ],
    ));

    assert_eq!(refused, format!("{child} is named twice"));
    assert!(set_configs(&family).is_empty());
}

#[test]
fn approving_refuses_an_unknown_child_of_the_proposal_before_its_backend() {
    let mut family = family();
    let child = family.child.clone();
    let id = propose(&mut family, vec![(&child, wish(None, None, None))]);
    let kept = family
        .fixture
        .app
        .sessions
        .all()
        .iter()
        .filter(|kept| kept.id != child)
        .cloned()
        .collect();
    family.fixture.app.sessions.replace(kept);

    let refused = approve(
        &mut family,
        &id,
        vec![(child.clone(), settings("gone", None, None))],
    );

    assert!(matches!(refused, Err(AppError::UnknownSession(unknown)) if unknown == child));
}

#[test]
fn approving_refuses_an_archived_child_before_its_backend() {
    let (mut family, web, id) = with_two_children();
    family
        .fixture
        .app
        .change_session(web.clone(), |archived| {
            archived.archived = Some(Archived { at: 9 });
        })
        .unwrap();

    let refused = approve(
        &mut family,
        &id,
        vec![(web.clone(), settings("gone", None, None))],
    );

    assert!(matches!(refused, Err(AppError::Archived(archived)) if archived == web));
}

#[test]
fn approving_checks_the_rows_one_after_the_other() {
    let (mut family, _, id) = with_two_children();
    let (child, stranger) = (family.child.clone(), SessionId::new());
    let gone = settings("gone", None, None);

    let backend_first = approve(
        &mut family,
        &id,
        vec![
            (child.clone(), gone.clone()),
            (stranger.clone(), gone.clone()),
        ],
    );
    let stranger_first = approve(
        &mut family,
        &id,
        vec![(stranger.clone(), gone.clone()), (child.clone(), gone)],
    );

    assert!(
        matches!(backend_first, Err(AppError::UnknownBackend(gone)) if gone == backend_id("gone"))
    );
    assert_eq!(
        invalid_children(stranger_first),
        format!("{stranger} is not in the proposal")
    );
}

#[test]
fn a_row_that_fails_its_check_leaves_the_rows_before_it_unapplied() {
    type Break = fn(&mut Family, &SessionId) -> Vec<(SessionId, ChildSettings)>;
    let opus = settings("claude", Some("opus"), None);
    let breaks: [Break; 3] = [
        |_, web| vec![(web.clone(), settings("gone", None, None))],
        |family, web| {
            family
                .fixture
                .app
                .change_session(web.clone(), |archived| {
                    archived.archived = Some(Archived { at: 9 });
                })
                .unwrap();
            vec![(web.clone(), settings("claude", Some("opus"), None))]
        },
        |family, _| vec![(family.child.clone(), settings("claude", Some("opus"), None))],
    ];
    for broken in breaks {
        let (mut family, web, id) = with_two_children();
        let child = family.child.clone();
        let mut rows = vec![(child.clone(), opus.clone())];
        rows.extend(broken(&mut family, &web));

        let refused = approve(&mut family, &id, rows);

        assert!(refused.is_err());
        assert!(set_configs(&family).is_empty());
        let session = family.fixture.app.session(&child).unwrap();
        assert_eq!(session.model, Some(value("sonnet")));
        assert_eq!(settings_decision(&family, &id), None);
        assert!(family.fixture.app.awaits_decision(&family.parent));
    }
}

#[test]
fn a_row_that_keeps_a_backend_no_longer_configured_needs_no_configured_backend() {
    let mut family = with_options();
    let child = family.child.clone();
    family
        .fixture
        .app
        .change_session(child.clone(), |moved| {
            moved.backend = backend_id("gone");
        })
        .unwrap();
    let id = propose(&mut family, vec![(&child, wish(None, Some("opus"), None))]);

    let configured = approve(
        &mut family,
        &id,
        vec![(child.clone(), settings("gone", Some("opus"), Some("high")))],
    )
    .unwrap();

    assert_eq!(configured[0].outcome, ConfigOutcome::Applied);
    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.backend, backend_id("gone"));
    assert_eq!(session.model, Some(value("opus")));
}

#[test]
fn a_row_equal_to_the_pending_settings_is_unchanged_and_one_equal_to_the_record_is_not() {
    let mut family = with_options();
    let child = family.child.clone();
    let pending = settings("claude", Some("haiku"), Some("high"));
    family
        .fixture
        .app
        .change_session(child.clone(), |waiting| {
            waiting.pending_settings = Some(pending.clone());
        })
        .unwrap();
    let first = propose(&mut family, vec![(&child, wish(None, None, None))]);
    let second = propose_another(&mut family, vec![(&child, wish(None, None, None))]);

    let unchanged = approve(&mut family, &first, vec![(child.clone(), pending.clone())]).unwrap();

    assert_eq!(unchanged[0].outcome, ConfigOutcome::Unchanged);
    assert!(set_configs(&family).is_empty());
    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.pending_settings, Some(pending));
    assert_eq!(session.model, Some(value("sonnet")));

    let own = settings("claude", Some("sonnet"), Some("high"));
    let applied = approve(&mut family, &second, vec![(child.clone(), own)]).unwrap();

    assert_eq!(applied[0].outcome, ConfigOutcome::Applied);
    assert!(set_configs(&family).is_empty());
    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.pending_settings, None);
    assert_eq!(session.model, Some(value("sonnet")));
}

#[test]
fn an_error_applying_the_second_row_leaves_the_first_applied_and_the_proposal_undecided() {
    let (mut family, web, id) = with_two_children();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let opus = settings("claude", Some("opus"), Some("high"));
    let woken = prompts(&family.fixture.backend, &parent).len();
    // The first row's model change goes out; the second row's does not.
    family.fixture.backend.fail_call_after(1);

    let failed = approve(
        &mut family,
        &id,
        vec![(child.clone(), opus.clone()), (web.clone(), opus)],
    );

    assert!(matches!(failed, Err(AppError::Backend(_))), "{failed:?}");
    let app = &family.fixture.app;
    assert_eq!(app.session(&child).unwrap().model, Some(value("opus")));
    assert_eq!(app.session(&web).unwrap().model, Some(value("sonnet")));
    assert_eq!(settings_decision(&family, &id), None);
    assert!(app.awaits_decision(&parent));
    assert_eq!(prompts(&family.fixture.backend, &parent).len(), woken);
}

#[test]
fn a_child_whose_permission_request_outlasted_its_turn_keeps_approved_settings_pending() {
    let mut family = with_options();
    let child = family.child.clone();
    let id = propose(&mut family, vec![(&child, wish(None, Some("opus"), None))]);
    orchestrate(&mut family.fixture, &child);
    send(&mut family.fixture, &child, read_request());
    end_with(&mut family.fixture, &child, "Endpoint added.");
    assert_eq!(status(&family.fixture.app, &child), Status::WaitingForYou);
    let opus = settings("claude", Some("opus"), Some("high"));

    let configured = approve(&mut family, &id, vec![(child.clone(), opus.clone())]).unwrap();

    assert_eq!(configured[0].outcome, ConfigOutcome::AfterTurn);
    assert!(set_configs(&family).is_empty());
    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.pending_settings, Some(opus));
}

/// [`family`] whose app's store queue logs the commands it is sent, with the log taken empty.
fn logging() -> (Family, crate::app::test_support::QueueLog) {
    let backends = ["claude", "work"]
        .into_iter()
        .map(|name| BackendInfo {
            id: backend_id(name),
            name: name.into(),
            command: format!("agent-{name}"),
        })
        .collect();
    let (made, log) = crate::app::test_support::logging_family_with(backends, backend_id("claude"));
    let family = Family {
        dir: made.dir,
        fixture: made.fixture,
        project: made.project,
        parent: made.parent,
        child: made.child,
    };
    log.take();
    (family, log)
}

/// Opens a review of `session`, reviewed after each unit.
fn open_review_of(family: &mut Family, session: &SessionId) {
    let review = OpenReview {
        id: ReviewId::new(),
        from: "base".into(),
        to: "h1".into(),
        summary: "Adds the endpoint".into(),
        requested_at: 0,
        rewritten: false,
    };
    family
        .fixture
        .app
        .change_session(session.clone(), |reviewed| {
            reviewed.review = ReviewMode::EachUnit;
            let mut state = ReviewState::started("base".into());
            state.open(review);
            reviewed.review_state = Some(state);
        })
        .unwrap();
}

fn records_of(family: &Family, session: &SessionId) -> Vec<TranscriptRecord> {
    family
        .fixture
        .store
        .load_records(family.project.clone(), session.clone())
        .unwrap()
}

#[test]
fn approving_applies_every_row_before_it_records_the_decision() {
    let (mut family, log) = logging();
    let (child, project, parent) = (
        family.child.clone(),
        family.project.clone(),
        family.parent.clone(),
    );
    send(
        &mut family.fixture,
        &child,
        AgentUpdate::ConfigOptions(agent_options("sonnet")),
    );
    let web = attached_child(&mut family.fixture, &project, &parent, "web", "Web page");
    let id = propose(
        &mut family,
        vec![
            (&child, wish(None, Some("opus"), None)),
            (&web, wish(None, None, None)),
        ],
    );
    log.take();

    approve(
        &mut family,
        &id,
        vec![
            (child, settings("claude", Some("opus"), Some("high"))),
            (web, settings("work", Some("gpt"), None)),
        ],
    )
    .unwrap();

    assert_eq!(
        log.take(),
        [
            "save sessions",
            "save sessions",
            "save sessions",
            "save sessions",
            "append ProposalDecided",
            "append PartiturPrompt",
            "save sessions"
        ]
    );
}

#[test]
fn an_unconfigured_new_backend_is_refused_before_the_review_changes() {
    let (mut family, log) = logging();
    let child = family.child.clone();
    let saves = family.fixture.store.session_saves(&family.project);
    log.take();

    let refused = family.fixture.app.apply_settings(
        &child,
        ChildSettings {
            review: ReviewMode::EachUnit,
            ..settings("gone", Some("opus"), None)
        },
    );

    assert!(matches!(refused, Err(AppError::UnknownBackend(gone)) if gone == backend_id("gone")));
    assert!(log.take().is_empty());
    assert_eq!(family.fixture.store.session_saves(&family.project), saves);
    assert_eq!(family.fixture.git.calls(), []);
    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.review, ReviewMode::None);
    assert!(!session.review_note);
    assert_eq!(session.model, None);
}

#[test]
fn a_child_without_agent_has_its_review_closed_before_the_notice_and_the_record() {
    let (mut family, log) = logging();
    let child = family.child.clone();
    finish(&mut family.fixture, &child, "Done.");
    open_review_of(&mut family, &child);
    family.fixture.app.forget_session(&child);
    log.take();

    apply(&mut family, settings("work", Some("opus"), None));

    assert_eq!(
        log.take(),
        [
            "append ReviewClosed",
            "save sessions",
            "save sessions",
            "append Notice",
            "save sessions"
        ]
    );
}

#[test]
fn a_child_with_an_agent_has_its_review_closed_before_the_backend_switches() {
    let (mut family, log) = logging();
    let child = family.child.clone();
    finish(&mut family.fixture, &child, "Done.");
    open_review_of(&mut family, &child);
    log.take();

    apply(&mut family, settings("work", Some("opus"), None));

    let log = log.take();
    assert_eq!(&log[..2], ["append ReviewClosed", "save sessions"]);
    assert_eq!(log[3], "append Notice");
    assert!(matches!(
        family.fixture.backend.calls().last(),
        Some(Call::NewSession { backend, .. }) if *backend == backend_id("work")
    ));
}

#[test]
fn a_child_without_agent_and_without_history_gets_no_switch_notice() {
    let mut family = family();
    let child = family.child.clone();
    family.fixture.app.forget_session(&child);
    family
        .fixture
        .app
        .change_session(child.clone(), |stale| {
            stale.backend_session = Some(BackendSessionId::new("old"));
            stale.instructions_injected = true;
        })
        .unwrap();

    apply(&mut family, settings("work", Some("opus"), Some("high")));

    assert!(
        !records_of(&family, &child)
            .iter()
            .any(|record| matches!(record, TranscriptRecord::Notice(_)))
    );
    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.backend_session, None);
    assert!(!session.instructions_injected);
}

#[test]
fn a_switched_child_runs_the_model_and_effort_of_the_new_settings() {
    let mut family = family();
    let child = family.child.clone();

    apply(&mut family, settings("work", Some("opus"), Some("high")));

    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.backend, backend_id("work"));
    assert_eq!(session.model, Some(value("opus")));
    assert_eq!(session.effort, Some(value("high")));
}

#[test]
fn applying_drops_the_pending_settings_on_every_branch() {
    let pending = settings("claude", Some("haiku"), None);
    for (applied, attached) in [
        (settings("claude", Some("opus"), None), true),
        (settings("work", None, None), true),
        (settings("work", None, None), false),
    ] {
        let mut family = with_options();
        let child = family.child.clone();
        if !attached {
            family.fixture.app.forget_session(&child);
        }
        family
            .fixture
            .app
            .change_session(child.clone(), |waiting| {
                waiting.pending_settings = Some(pending.clone());
            })
            .unwrap();

        apply(&mut family, applied);

        let session = family.fixture.app.session(&child).unwrap();
        assert_eq!(session.pending_settings, None);
    }
}

#[test]
fn a_switched_child_keeps_its_status_only_where_it_still_waits_for_you() {
    let waiting = |prepare: fn(&mut Family)| {
        let mut family = family();
        let child = family.child.clone();
        prepare(&mut family);
        family
            .fixture
            .app
            .set_status(child.clone(), Status::WaitingForYou)
            .unwrap();
        apply(
            &mut family,
            ChildSettings {
                review: ReviewMode::EachUnit,
                ..settings("work", None, None)
            },
        );
        status(&family.fixture.app, &child)
    };

    let nothing = waiting(|_| {});
    let question = waiting(|family| {
        family
            .fixture
            .app
            .change_session(family.child.clone(), |asked| {
                asked.question = Some(QuestionId::new());
            })
            .unwrap();
    });
    let review = waiting(|family| {
        let child = family.child.clone();
        open_review_of(family, &child);
    });

    // The review mode of the settings is the one the child runs, so the review stays open.
    assert_eq!(nothing, Status::Idle);
    assert_eq!(question, Status::WaitingForYou);
    assert_eq!(review, Status::WaitingForYou);
}

#[test]
fn a_switched_child_with_an_undecided_proposal_keeps_waiting() {
    let mut family = family();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    propose(&mut family, vec![(&child, wish(None, None, None))]);
    family
        .fixture
        .app
        .set_status(parent.clone(), Status::WaitingForYou)
        .unwrap();

    family
        .fixture
        .app
        .apply_settings(&parent, settings("work", None, None))
        .unwrap();

    let app = &family.fixture.app;
    assert_eq!(app.session(&parent).unwrap().backend, backend_id("work"));
    assert_eq!(status(app, &parent), Status::WaitingForYou);
}

#[test]
fn a_switched_interrupted_child_is_idle_and_a_switched_idle_one_stays_so() {
    for before in [Status::Interrupted, Status::Idle] {
        let mut family = family();
        let child = family.child.clone();
        family
            .fixture
            .app
            .set_status(child.clone(), before)
            .unwrap();

        apply(&mut family, settings("work", None, None));

        assert_eq!(status(&family.fixture.app, &child), Status::Idle);
    }
}

#[test]
fn turning_review_off_without_an_open_review_closes_none_and_releases_nothing() {
    let mut family = family();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    // A turn stopped for its orchestrator leaves a queued follow-up that nothing drains.
    orchestrate(&mut family.fixture, &child);
    call_send_to_child(&mut family.fixture, &parent, &child, "Also add tests").unwrap();
    family
        .fixture
        .app
        .change_session(child.clone(), |reviewed| {
            reviewed.review = ReviewMode::EachUnit;
            reviewed.review_state = Some(ReviewState::started("base".into()));
        })
        .unwrap();
    family.fixture.app.stop_children(&parent).unwrap();
    send(
        &mut family.fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );
    assert_eq!(deferred(&family.fixture.app, &child), 1);
    let sent = prompts(&family.fixture.backend, &child).len();

    apply(&mut family, settings("claude", None, None));

    assert!(
        !records_of(&family, &child)
            .iter()
            .any(|record| matches!(record, TranscriptRecord::ReviewClosed { .. }))
    );
    assert_eq!(family.fixture.git.calls(), []);
    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.review, ReviewMode::None);
    assert!(session.review_note);
    assert_eq!(deferred(&family.fixture.app, &child), 1);
    assert_eq!(prompts(&family.fixture.backend, &child).len(), sent);
}

// Two guards keep git unasked here, the one in `apply_review` and the one in
// `ReviewFlow::start`; the test fails only when both are broken.
#[test]
fn turning_review_off_before_any_review_started_asks_git_for_nothing() {
    let mut family = family();
    let child = family.child.clone();
    family
        .fixture
        .app
        .change_session(child, |reviewed| reviewed.review = ReviewMode::EachUnit)
        .unwrap();

    apply(&mut family, settings("claude", None, None));

    assert_eq!(family.fixture.git.calls(), []);
}

#[test]
fn changing_the_review_mode_keeps_an_open_review_and_the_wait_for_it() {
    let mut family = waiting_at_review();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    call_send_to_child(&mut family.fixture, &parent, &child, "Also add tests").unwrap();
    let sent = prompts(&family.fixture.backend, &child).len();

    apply(
        &mut family,
        ChildSettings {
            review: ReviewMode::AtEnd,
            ..settings("claude", None, None)
        },
    );

    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.review, ReviewMode::AtEnd);
    assert!(session.review_note);
    assert!(session.review_state.as_ref().unwrap().open.is_some());
    assert!(
        !records_of(&family, &child)
            .iter()
            .any(|record| matches!(record, TranscriptRecord::ReviewClosed { .. }))
    );
    assert_eq!(status(&family.fixture.app, &child), Status::WaitingForYou);
    assert_eq!(deferred(&family.fixture.app, &child), 1);
    assert_eq!(prompts(&family.fixture.backend, &child).len(), sent);
}

#[test]
fn the_same_review_mode_sets_no_note_and_leaves_an_open_review() {
    let mut family = waiting_at_review();
    let child = family.child.clone();

    apply(
        &mut family,
        ChildSettings {
            review: ReviewMode::EachUnit,
            ..settings("claude", Some("opus"), None)
        },
    );

    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.model, Some(value("opus")));
    assert!(!session.review_note);
    assert!(session.review_state.as_ref().unwrap().open.is_some());
    assert_eq!(status(&family.fixture.app, &child), Status::WaitingForYou);
}

#[test]
fn a_start_commit_git_refuses_is_noted_and_no_error() {
    let (mut family, log) = logging();
    let child = family.child.clone();
    family.fixture.git.refuse_next_request();
    log.take();

    let outcome = family.fixture.app.apply_settings(
        &child,
        ChildSettings {
            review: ReviewMode::EachUnit,
            ..settings("claude", None, None)
        },
    );

    assert_eq!(outcome.unwrap(), ConfigOutcome::Applied);
    assert_eq!(
        log.take(),
        ["save sessions", "append Notice", "save sessions"]
    );
    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.review, ReviewMode::EachUnit);
    assert!(session.review_note);
    let records = records_of(&family, &child);
    assert!(matches!(
        records.last(),
        Some(TranscriptRecord::Notice(note)) if note.starts_with("could not read the start commit: ")
    ));
}

#[test]
fn a_new_effort_alone_is_sent_and_the_model_is_not() {
    let mut family = with_options();

    apply(&mut family, settings("claude", Some("sonnet"), Some("low")));

    assert_eq!(
        set_configs(&family),
        [(ConfigId::new("effort"), value("low"))]
    );
    let child = family.fixture.app.session(&family.child).unwrap();
    assert_eq!(child.effort, Some(value("low")));
}

#[test]
fn a_model_left_to_the_agent_sends_no_model_and_the_new_effort_goes_out() {
    let mut family = with_options();

    apply(&mut family, settings("claude", None, Some("low")));

    assert_eq!(
        set_configs(&family),
        [(ConfigId::new("effort"), value("low"))]
    );
    let child = family.fixture.app.session(&family.child).unwrap();
    assert_eq!(
        (child.model.clone(), child.effort.clone()),
        (None, Some(value("low")))
    );
}

#[test]
fn an_effort_left_to_the_agent_sends_nothing_and_is_recorded() {
    let mut family = with_options();

    apply(&mut family, settings("claude", Some("sonnet"), None));

    assert!(set_configs(&family).is_empty());
    let child = family.fixture.app.session(&family.child).unwrap();
    assert_eq!(child.effort, None);
}

#[test]
fn a_new_model_alone_makes_the_effort_wait_for_nothing() {
    let mut family = with_options();
    let child = family.child.clone();

    apply(&mut family, settings("claude", Some("opus"), Some("high")));

    assert!(!family.fixture.app.effort_pending(&child));
    send(
        &mut family.fixture,
        &child,
        AgentUpdate::ConfigOptions(agent_options("opus")),
    );
    assert_eq!(
        set_configs(&family),
        [(ConfigId::new("model"), value("opus"))]
    );
}

#[test]
fn a_model_without_an_option_to_set_lets_the_new_effort_go_out_at_once() {
    let mut family = family();
    let child = family.child.clone();
    send(
        &mut family.fixture,
        &child,
        AgentUpdate::ConfigOptions(vec![crate::app::test_support::effort(
            "high",
            &["low", "high"],
        )]),
    );

    apply(&mut family, settings("claude", Some("opus"), Some("low")));

    assert_eq!(
        set_configs(&family),
        [(ConfigId::new("effort"), value("low"))]
    );
    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.model, Some(value("opus")));
    assert_eq!(session.effort, Some(value("low")));
}

#[test]
fn a_command_the_backend_cannot_queue_leaves_the_record_as_it_was() {
    let mut family = with_options();
    let child = family.child.clone();
    family.fixture.backend.fail_next_call();

    let failed = family
        .fixture
        .app
        .apply_settings(&child, settings("claude", Some("opus"), Some("low")));

    assert!(matches!(failed, Err(AppError::Backend(_))), "{failed:?}");
    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.model, Some(value("sonnet")));
    assert_eq!(session.effort, Some(value("high")));
    assert_eq!(set_configs(&family).len(), 1);
}

#[test]
fn a_child_whose_agent_is_not_attached_gets_model_and_effort_recorded_only() {
    let mut family = family();
    let parent = family.child.clone();
    let (starting, _) = unattached_child(&mut family.fixture, &family.project, &parent);
    let idle = family.child.clone();
    family.fixture.app.forget_session(&idle);
    let calls = family.fixture.backend.calls().len();

    let recorded = apply(&mut family, settings("claude", Some("opus"), Some("low")));
    family.child = starting.clone();
    let applied = apply(&mut family, settings("claude", Some("opus"), Some("low")));

    assert_eq!(recorded, ConfigOutcome::Recorded);
    assert_eq!(applied, ConfigOutcome::Applied);
    assert_eq!(family.fixture.backend.calls().len(), calls);
    for session in [idle, starting] {
        let session = family.fixture.app.session(&session).unwrap();
        assert_eq!(session.model, Some(value("opus")));
        assert_eq!(session.effort, Some(value("low")));
    }
}

#[test]
fn superseding_the_review_of_a_child_with_an_undecided_proposal_keeps_it_waiting() {
    let mut family = family();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    propose(&mut family, vec![(&child, wish(None, None, None))]);
    open_review_of(&mut family, &parent);
    family
        .fixture
        .app
        .set_status(parent.clone(), Status::WaitingForYou)
        .unwrap();

    family
        .fixture
        .app
        .apply_settings(&parent, settings("claude", None, None))
        .unwrap();

    let app = &family.fixture.app;
    assert_eq!(app.session(&parent).unwrap().review, ReviewMode::None);
    assert!(app.review_open(&parent).is_none());
    assert_eq!(status(app, &parent), Status::WaitingForYou);
}

#[test]
fn settings_that_fail_at_the_turns_end_for_another_reason_are_dropped_with_its_text() {
    let (mut family, log) = logging();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    send(
        &mut family.fixture,
        &child,
        AgentUpdate::ConfigOptions(agent_options("sonnet")),
    );
    orchestrate(&mut family.fixture, &child);
    family
        .fixture
        .app
        .change_session(child.clone(), |pending| {
            pending.pending_settings = Some(settings("claude", Some("opus"), Some("high")));
        })
        .unwrap();
    send(
        &mut family.fixture,
        &child,
        AgentUpdate::AgentText("Endpoint added.".into()),
    );
    family.fixture.backend.fail_next_call();
    log.take();

    send(
        &mut family.fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    let why = AppError::Backend(crate::backend::BackendError::Unavailable(
        "recording backend".into(),
    ));
    let notice = TranscriptRecord::Notice(format!("settings not applied: {why}"));
    assert_eq!(records_of(&family, &child).last(), Some(&notice));
    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.pending_settings, None);
    assert_eq!(session.model, Some(value("sonnet")));
    // The notice goes in the transcript before the pending settings leave the record.
    assert_eq!(
        log.take()[..5],
        [
            "append TurnEnded",
            "save sessions",
            "append Notice",
            "save sessions",
            "append ChildResult"
        ]
    );
    let result = last_prompt(&family.fixture.backend, &parent);
    assert!(
        result.ends_with("\nEndpoint added.\n</child-message>\n</partitur-event>"),
        "{result}"
    );
    assert!(!result.contains("settings applied"), "{result}");
}

#[test]
fn every_sessions_pending_settings_apply_at_load_and_a_failing_one_stops_no_other() {
    for failing_first in [true, false] {
        let store = MemoryStore::new();
        let mut family = family_on(store.clone());
        let (project, parent, child) = (
            family.project.clone(),
            family.parent.clone(),
            family.child.clone(),
        );
        let web = attached_child(&mut family.fixture, &project, &parent, "web", "Web page");
        // Only `claude` is configured when the app loads again.
        let (gone, work) = (
            settings("work", None, None),
            settings("claude", Some("opus"), None),
        );
        let (for_child, for_web) = if failing_first {
            (gone, work.clone())
        } else {
            (work.clone(), gone)
        };
        for (session, pending) in [(&child, for_child), (&web, for_web)] {
            family
                .fixture
                .app
                .change_session(session.clone(), |waiting| {
                    waiting.pending_settings = Some(pending);
                })
                .unwrap();
        }

        let backend = RecordingBackend::new();
        let app = app_on(&store, &backend);

        let (applied, dropped) = if failing_first {
            (&web, &child)
        } else {
            (&child, &web)
        };
        let session = app.session(applied).unwrap();
        assert_eq!(session.model, Some(value("opus")));
        assert_eq!(session.pending_settings, None);
        assert_eq!(saved(&store, &project, applied).model, Some(value("opus")));
        assert_eq!(saved(&store, &project, applied).pending_settings, None);
        let session = app.session(dropped).unwrap();
        assert_eq!(session.backend, backend_id("claude"));
        assert_eq!(session.model, None);
        assert_eq!(session.pending_settings, None);
        assert_eq!(saved(&store, &project, dropped).pending_settings, None);
    }
}

#[test]
fn a_row_of_a_child_in_a_turn_says_so_and_nothing_on_it_is_picked() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(
        &mut family,
        vec![(
            &child,
            Suggested {
                review: Some(ReviewMode::AtEnd),
                ..Suggested::default()
            },
        )],
    );
    orchestrate(&mut family.fixture, &child);

    let rows = family.fixture.app.settings_start(&parent, &id).unwrap();

    assert!(rows[0].in_turn);
    assert!(!rows[0].pending);
    assert_eq!(rows[0].picked, Picked::default());
    assert!(!rows[0].review_picked);
    assert_eq!(rows[0].settings.review, ReviewMode::AtEnd);
    assert_eq!(rows[0].current.review, ReviewMode::None);
}

#[test]
fn a_row_whose_child_is_in_a_turn_by_a_waiting_permission_request_says_so() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(&mut family, vec![(&child, wish(None, None, None))]);
    orchestrate(&mut family.fixture, &child);
    send(&mut family.fixture, &child, read_request());
    end_with(&mut family.fixture, &child, "Endpoint added.");

    let rows = family.fixture.app.settings_start(&parent, &id).unwrap();

    assert!(rows[0].in_turn);
}

#[test]
fn the_rows_of_an_unknown_orchestrator_or_proposal_are_refused_in_that_order() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(&mut family, vec![(&child, wish(None, None, None))]);
    call_tool(
        &mut family.fixture,
        &parent,
        OrchestratorTool::ProposeChildren(vec![proposed("api", "Do it", "Split")]),
    )
    .unwrap();
    let split = proposal_id(&family.fixture.app, &parent);
    let unknown = ProposalId::new();
    let app = &family.fixture.app;

    let nobody = app.settings_start(&SessionId::new(), &unknown);
    let no_proposal = app.settings_start(&parent, &unknown);
    let not_settings = app.settings_start(&parent, &split);
    family
        .fixture
        .app
        .reject_proposal(parent.clone(), id.clone(), None)
        .unwrap();
    let decided = family.fixture.app.settings_start(&parent, &id);

    assert!(matches!(nobody, Err(AppError::UnknownSession(_))));
    assert!(matches!(no_proposal, Err(AppError::UnknownProposal(refused)) if refused == unknown));
    assert!(matches!(not_settings, Err(AppError::UnknownProposal(refused)) if refused == split));
    assert!(matches!(decided, Err(AppError::UnknownProposal(refused)) if refused == id));
}

/// A project-wide session that is a child of the orchestrator of `family`.
fn project_child(family: &mut Family) -> SessionId {
    let (project, parent) = (family.project.clone(), family.parent.clone());
    let child = attached_session(&mut family.fixture, &project, Scope::Project);
    family
        .fixture
        .app
        .change_session(child.clone(), |spawned| {
            spawned.role = crate::session::Role::Child { parent };
            spawned.title = "Whole project".into();
        })
        .unwrap();
    child
}

#[test]
fn a_row_of_a_child_of_the_whole_project_needs_a_repository_at_the_root() {
    let mut family = family();
    let (parent, child) = (family.parent.clone(), project_child(&mut family));
    let id = propose(&mut family, vec![(&child, wish(None, None, None))]);

    let refused = family.fixture.app.settings_start(&parent, &id);

    assert!(
        matches!(refused, Err(AppError::InvalidChildren(reason)) if reason == format!("{child} works in no repository"))
    );

    // A project that is a repository itself.
    // The empty name makes the project folder itself the repository.
    let dir = project_dir(&[""]);
    let mut fixture = fixture_on(
        MemoryStore::new(),
        vec![BackendInfo {
            id: backend_id("claude"),
            name: "claude".into(),
            command: "agent-claude".into(),
        }],
        backend_id("claude"),
    );
    let project = fixture.open(&at(dir.path()));
    let parent = attached_session(&mut fixture, &project, Scope::Project);
    fixture
        .app
        .change_session(parent.clone(), |orchestrator| {
            orchestrator.role = crate::session::Role::Orchestrator;
        })
        .unwrap();
    let mut family = Family {
        dir,
        fixture,
        project,
        child: parent.clone(),
        parent,
    };
    let (parent, child) = (family.parent.clone(), project_child(&mut family));
    let id = propose(&mut family, vec![(&child, wish(None, None, None))]);

    let rows = family.fixture.app.settings_start(&parent, &id).unwrap();

    let root = family
        .fixture
        .app
        .project(&family.project)
        .unwrap()
        .repositories
        .iter()
        .find(|repository| repository.is_root)
        .unwrap()
        .id
        .clone();
    assert_eq!(rows[0].repository, root);
    assert_eq!(rows[0].title, "Whole project");
}

/// The rows of the card of `proposal` as the card would report them with every row on
/// `backend` and `model`.
fn rows_on(
    family: &Family,
    orchestrator: &SessionId,
    proposal: &ProposalId,
    backend: &str,
    model: Option<&str>,
) -> Vec<crate::SettingsChoice> {
    let mut rows = family
        .fixture
        .app
        .settings_start(orchestrator, proposal)
        .unwrap();
    for row in &mut rows {
        row.settings = settings(backend, model, None);
    }
    rows
}

/// The folder each probe the backend was told to create works in, in order.
fn probe_folders(family: &Family) -> Vec<MachinePath> {
    probe_creates(family)
        .into_iter()
        .map(|(_, _, cwd, _)| cwd)
        .collect()
}

/// A second orchestrator of the project with a child in `web`, and what it proposed for it.
fn second_orchestrator(family: &mut Family) -> (SessionId, SessionId, ProposalId) {
    let project = family.project.clone();
    let other = attached_session(&mut family.fixture, &project, Scope::Project);
    let web = attached_child(&mut family.fixture, &project, &other, "web", "Web page");
    call_tool(
        &mut family.fixture,
        &other,
        OrchestratorTool::ConfigureChildren(vec![ProposedSettings {
            child: web.clone(),
            suggested: Suggested::default(),
        }]),
    )
    .unwrap();
    let ids = settings_proposals(&family.fixture.app, &other);
    assert_eq!(ids.len(), 1);
    (other, web, ids[0].clone())
}

/// Lets the model lists of `work` be known, reports `cards` of `work` rows and lets them
/// expire; returns the folder of the one probe that starts at the next event of the child.
fn folder_of_the_probe_the_cards_start(
    family: &mut Family,
    cards: &[(&SessionId, &ProposalId, Vec<crate::SettingsChoice>)],
    shown: Option<&SessionId>,
) -> MachinePath {
    let now = family.fixture.clock.now();
    family.fixture.app.probes.remember(
        &Machine::Local,
        &backend_id("work"),
        &agent_options("sonnet"),
        now,
    );
    for (orchestrator, proposal, rows) in cards {
        family
            .fixture
            .app
            .sync_settings_rows(orchestrator, proposal, rows)
            .unwrap();
    }
    if let Some(shown) = shown {
        select(
            &mut family.fixture.app,
            &family.fixture.store,
            shown.clone(),
        );
    }
    assert!(probe_creates(family).is_empty());
    family
        .fixture
        .clock
        .advance(crate::proposal_settings::CACHE_TTL + 1);
    let child = family.child.clone();
    send(
        &mut family.fixture,
        &child,
        AgentUpdate::Notice("anything".into()),
    );
    let folders = probe_folders(family);
    assert_eq!(folders.len(), 1);
    folders[0].clone()
}

#[test]
fn the_cards_of_the_shown_session_want_their_model_lists_first() {
    let mut orders = Vec::new();
    for shown in [0, 1] {
        let mut family = with_options();
        let (parent, child) = (family.parent.clone(), family.child.clone());
        let first = propose(&mut family, vec![(&child, wish(None, None, None))]);
        let (other, _, second) = second_orchestrator(&mut family);
        let cards = [
            (
                &parent,
                &first,
                rows_on(&family, &parent, &first, "work", Some("sonnet")),
            ),
            (
                &other,
                &second,
                rows_on(&family, &other, &second, "work", Some("sonnet")),
            ),
        ];
        let sessions = [parent.clone(), other.clone()];

        let folder =
            folder_of_the_probe_the_cards_start(&mut family, &cards, Some(&sessions[shown]));

        let root = at(family.dir.path());
        orders.push(folder.strip_prefix(&root).unwrap().clone());
    }
    assert_eq!(orders, [at("api"), at("web")]);
}

#[test]
fn the_cards_of_sessions_nobody_shows_want_their_model_lists_by_orchestrator() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let first = propose(&mut family, vec![(&child, wish(None, None, None))]);
    let (other, _, second) = second_orchestrator(&mut family);
    let cards = [
        (
            &other,
            &second,
            rows_on(&family, &other, &second, "work", Some("sonnet")),
        ),
        (
            &parent,
            &first,
            rows_on(&family, &parent, &first, "work", Some("sonnet")),
        ),
    ];
    let first_by_id = if parent.to_string() < other.to_string() {
        "api"
    } else {
        "web"
    };

    let folder = folder_of_the_probe_the_cards_start(&mut family, &cards, None);

    assert_eq!(folder, at(family.dir.path().join(first_by_id)));
}

#[test]
fn the_cards_of_one_orchestrator_want_their_model_lists_by_proposal() {
    let mut family = with_options();
    let (project, parent, child) = (
        family.project.clone(),
        family.parent.clone(),
        family.child.clone(),
    );
    let web = attached_child(&mut family.fixture, &project, &parent, "web", "Web page");
    let api = propose(&mut family, vec![(&child, wish(None, None, None))]);
    let on_web = propose_another(&mut family, vec![(&web, wish(None, None, None))]);
    let cards = [
        (
            &parent,
            &on_web,
            rows_on(&family, &parent, &on_web, "work", Some("sonnet")),
        ),
        (
            &parent,
            &api,
            rows_on(&family, &parent, &api, "work", Some("sonnet")),
        ),
    ];
    let first_by_id = if api.to_string() < on_web.to_string() {
        "api"
    } else {
        "web"
    };

    let folder = folder_of_the_probe_the_cards_start(&mut family, &cards, Some(&parent));

    assert_eq!(folder, at(family.dir.path().join(first_by_id)));
}

#[test]
fn the_rows_of_a_card_want_their_model_lists_in_the_order_the_card_reports_them() {
    for reversed in [false, true] {
        let mut family = with_options();
        let (project, parent, child) = (
            family.project.clone(),
            family.parent.clone(),
            family.child.clone(),
        );
        let web = attached_child(&mut family.fixture, &project, &parent, "web", "Web page");
        let id = propose(
            &mut family,
            vec![
                (&child, wish(None, None, None)),
                (&web, wish(None, None, None)),
            ],
        );
        let mut rows = rows_on(&family, &parent, &id, "work", Some("sonnet"));
        if reversed {
            rows.reverse();
        }

        let folder =
            folder_of_the_probe_the_cards_start(&mut family, &[(&parent, &id, rows)], None);

        let expected = if reversed { "web" } else { "api" };
        assert_eq!(folder, at(family.dir.path().join(expected)));
    }
}

#[test]
fn a_settings_card_row_on_a_backend_that_is_not_configured_wants_nothing() {
    let mut family = with_options();
    let (project, parent, child) = (
        family.project.clone(),
        family.parent.clone(),
        family.child.clone(),
    );
    let web = attached_child(&mut family.fixture, &project, &parent, "web", "Web page");
    let id = propose(
        &mut family,
        vec![
            (&child, wish(None, None, None)),
            (&web, wish(None, None, None)),
        ],
    );
    let mut rows = rows_on(&family, &parent, &id, "gone", None);
    rows[1].settings = settings("work", None, None);

    family
        .fixture
        .app
        .sync_settings_rows(&parent, &id, &rows)
        .unwrap();

    let probes = probe_creates(&family);
    assert_eq!(probes.len(), 1);
    assert_eq!(probes[0].1, "work");
    assert!(probes[0].2.as_path().ends_with("web"), "{:?}", probes[0].2);
}

#[test]
fn syncing_new_rows_replaces_the_rows_a_card_reported_before() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(&mut family, vec![(&child, wish(Some("work"), None, None))]);
    let rows = family.fixture.app.settings_start(&parent, &id).unwrap();
    family
        .fixture
        .app
        .sync_settings_rows(&parent, &id, &rows)
        .unwrap();
    let probes = probe_creates(&family);
    assert_eq!(probes.len(), 1);
    assert!(closed(&family).is_empty());

    family
        .fixture
        .app
        .sync_settings_rows(&parent, &id, &[])
        .unwrap();

    assert_eq!(closed(&family), [probes[0].0.clone()]);
}

#[test]
fn a_card_whose_orchestrator_is_gone_wants_nothing_though_its_proposal_is_undecided() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(&mut family, vec![(&child, wish(Some("work"), None, None))]);
    let rows = family.fixture.app.settings_start(&parent, &id).unwrap();
    family
        .fixture
        .app
        .sync_settings_rows(&parent, &id, &rows)
        .unwrap();
    let probes = probe_creates(&family);
    assert_eq!(probes.len(), 1);
    let kept = family
        .fixture
        .app
        .sessions
        .all()
        .iter()
        .filter(|kept| kept.id != parent)
        .cloned()
        .collect();
    family.fixture.app.sessions.replace(kept);
    assert!(closed(&family).is_empty());

    family.fixture.app.sync_probes();

    assert_eq!(closed(&family), [probes[0].0.clone()]);
}

#[test]
fn a_child_whose_agent_closed_gets_no_model_command_for_the_new_model() {
    let mut family = with_options();
    let child = family.child.clone();
    family
        .fixture
        .app
        .apply_event(BackendEvent::SessionClosed {
            session: child.clone(),
            error: SessionFailure::AgentExited,
        })
        .unwrap();
    let calls = family.fixture.backend.calls().len();

    let outcome = apply(&mut family, settings("claude", Some("opus"), Some("low")));

    assert_eq!(outcome, ConfigOutcome::Recorded);
    assert_eq!(family.fixture.backend.calls().len(), calls);
    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.model, Some(value("opus")));
    assert_eq!(session.effort, Some(value("low")));
}

#[test]
fn a_card_whose_proposal_is_no_longer_undecided_wants_nothing() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(&mut family, vec![(&child, wish(Some("work"), None, None))]);
    let rows = family.fixture.app.settings_start(&parent, &id).unwrap();
    family
        .fixture
        .app
        .sync_settings_rows(&parent, &id, &rows)
        .unwrap();
    let probes = probe_creates(&family);
    assert_eq!(probes.len(), 1);
    // The card stays in the app's map while its proposal is no longer undecided.
    family.fixture.app.undecided.forget(&parent);
    assert!(closed(&family).is_empty());

    family.fixture.app.sync_probes();

    assert_eq!(closed(&family), [probes[0].0.clone()]);
}

#[test]
fn the_rows_of_a_card_want_the_folder_of_their_orchestrators_project() {
    let mut family = with_options();
    let other_dir = project_dir(&["api", "web"]);
    let other = family.fixture.open(&at(other_dir.path()));
    let orchestrator = attached_session(&mut family.fixture, &other, Scope::Project);
    let child = attached_child(
        &mut family.fixture,
        &other,
        &orchestrator,
        "web",
        "Web page",
    );
    call_tool(
        &mut family.fixture,
        &orchestrator,
        OrchestratorTool::ConfigureChildren(vec![ProposedSettings {
            child,
            suggested: wish(Some("work"), None, None),
        }]),
    )
    .unwrap();
    let id = settings_proposals(&family.fixture.app, &orchestrator).remove(0);
    let rows = family
        .fixture
        .app
        .settings_start(&orchestrator, &id)
        .unwrap();

    family
        .fixture
        .app
        .sync_settings_rows(&orchestrator, &id, &rows)
        .unwrap();

    assert_eq!(probe_folders(&family), [at(other_dir.path().join("web"))]);
}

#[test]
fn a_settings_card_row_on_a_model_whose_efforts_are_unknown_wants_a_probe() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(&mut family, vec![(&child, wish(None, Some("opus"), None))]);
    let rows = family.fixture.app.settings_start(&parent, &id).unwrap();
    assert_eq!(rows[0].current.model, Some(value("sonnet")));
    assert_eq!(rows[0].settings.model, Some(value("opus")));

    family
        .fixture
        .app
        .sync_settings_rows(&parent, &id, &rows)
        .unwrap();

    let probes = probe_creates(&family);
    assert_eq!(probes.len(), 1);
    assert_eq!(probes[0].1, "claude");
}

#[test]
fn the_cards_of_sessions_nobody_shows_are_ordered_by_orchestrator_before_proposal() {
    // Ids are random: try until the order of the orchestrators and that of their proposals
    // disagree, so that only the orchestrator decides which card comes first.
    for _ in 0..64 {
        let mut family = with_options();
        let (parent, child) = (family.parent.clone(), family.child.clone());
        let first = propose(&mut family, vec![(&child, wish(None, None, None))]);
        let (other, _, second) = second_orchestrator(&mut family);
        let by_orchestrator = parent.to_string() < other.to_string();
        if by_orchestrator == (first.to_string() < second.to_string()) {
            continue;
        }
        let cards = [
            (
                &parent,
                &first,
                rows_on(&family, &parent, &first, "work", Some("sonnet")),
            ),
            (
                &other,
                &second,
                rows_on(&family, &other, &second, "work", Some("sonnet")),
            ),
        ];

        let folder = folder_of_the_probe_the_cards_start(&mut family, &cards, None);

        let wanted = if by_orchestrator { "api" } else { "web" };
        assert_eq!(folder, at(family.dir.path().join(wanted)));
        return;
    }
    panic!("the ids never disagreed in 64 tries");
}

#[test]
fn rows_refused_while_the_transcript_is_not_loaded_leave_no_card_behind() {
    // Ids are random: try until the refused card's proposal sorts before the other one, so
    // that a card left behind would be asked for first.
    for _ in 0..64 {
        let mut family = with_options();
        let (project, parent, child) = (
            family.project.clone(),
            family.parent.clone(),
            family.child.clone(),
        );
        let web = attached_child(&mut family.fixture, &project, &parent, "web", "Web page");
        let id = propose(&mut family, vec![(&child, wish(Some("work"), None, None))]);
        let other = propose_another(&mut family, vec![(&web, wish(Some("work"), None, None))]);
        if id.to_string() > other.to_string() {
            continue;
        }
        let rows = family.fixture.app.settings_start(&parent, &id).unwrap();
        let root = at(family.dir.path());
        let (mut restarted, _dir) = restarted(family);

        // The restarted app has not loaded the orchestrator's transcript yet.
        let refused = restarted.app.sync_settings_rows(&parent, &id, &rows);
        assert!(
            matches!(refused, Err(AppError::UnknownProposal(_))),
            "{refused:?}"
        );
        select(&mut restarted.app, &restarted.store, parent.clone());
        let others = restarted.app.settings_start(&parent, &other).unwrap();
        assert_eq!(others.len(), 1);

        // The rows of the other card make the probes look at every card: only theirs are
        // wanted.
        restarted
            .app
            .sync_settings_rows(&parent, &other, &others)
            .unwrap();
        let folders: Vec<_> = restarted
            .backend
            .calls()
            .into_iter()
            .filter_map(|call| match call {
                Call::NewSession { session, cwd, .. }
                    if restarted.app.session(&session).is_err() =>
                {
                    Some(cwd)
                }
                _ => None,
            })
            .collect();
        assert_eq!(folders, [root.join("web")]);
        return;
    }
    panic!("the ids never sorted as wanted in 64 tries");
}

#[test]
fn a_stopped_turn_that_superseded_the_review_leaves_the_child_idle() {
    let mut family = reviews_turned_off_mid_turn();
    let (parent, child) = (family.parent.clone(), family.child.clone());

    family.fixture.app.stop_children(&parent).unwrap();
    send(
        &mut family.fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::Cancelled),
    );

    assert_eq!(status(&family.fixture.app, &child), Status::Idle);
}

#[test]
fn pending_settings_that_supersede_a_review_release_the_child_at_load() {
    let store = MemoryStore::new();
    let mut family = family_on(store.clone());
    let child = family.child.clone();
    open_review_of(&mut family, &child);
    family
        .fixture
        .app
        .change_session(child.clone(), |waiting| {
            waiting.status = Status::WaitingForYou;
            waiting.pending_settings = Some(ChildSettings {
                review: ReviewMode::None,
                ..settings("claude", None, None)
            });
        })
        .unwrap();

    let backend = RecordingBackend::new();
    let app = app_on(&store, &backend);

    let session = app.session(&child).unwrap();
    assert_eq!(session.review, ReviewMode::None);
    assert_eq!(session.pending_settings, None);
    assert_eq!(session.status, Status::Idle);
}

#[test]
fn a_follow_up_the_backend_cannot_queue_leaves_the_child_released_from_its_review() {
    let mut family = waiting_at_review();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    call_send_to_child(&mut family.fixture, &parent, &child, "Also add tests").unwrap();
    assert_eq!(deferred(&family.fixture.app, &child), 1);
    family.fixture.backend.fail_call_after(0);

    let failed = family
        .fixture
        .app
        .apply_settings(&child, settings("claude", None, None));

    assert!(matches!(failed, Err(AppError::Backend(_))), "{failed:?}");
    assert_eq!(status(&family.fixture.app, &child), Status::Idle);
    assert_eq!(
        family.fixture.app.session(&child).unwrap().review,
        ReviewMode::None
    );
}

#[test]
fn a_row_of_a_child_in_a_repository_the_project_no_longer_lists_still_has_it() {
    let mut family = family();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(&mut family, vec![(&child, wish(None, None, None))]);
    let before = family.fixture.app.settings_start(&parent, &id);
    family
        .fixture
        .app
        .change_session(child.clone(), |moved| {
            moved.scope = Scope::Repository(crate::ids::RepositoryId::try_from("gone").unwrap());
        })
        .unwrap();

    let rows = family.fixture.app.settings_start(&parent, &id);

    assert!(before.is_ok());
    assert_eq!(
        rows.unwrap()[0].repository,
        crate::ids::RepositoryId::try_from("gone").unwrap()
    );
}

#[test]
fn an_effort_for_an_agent_that_offers_no_such_option_is_recorded_and_no_error() {
    let mut family = family();
    let child = family.child.clone();
    let calls = family.fixture.backend.calls().len();

    let outcome = apply(&mut family, settings("claude", None, Some("low")));

    assert_eq!(outcome, ConfigOutcome::Applied);
    assert!(set_configs(&family).is_empty());
    assert_eq!(family.fixture.backend.calls().len(), calls);
    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.effort, Some(value("low")));
}

#[test]
fn a_new_model_with_the_agent_default_effort_still_makes_the_effort_wait() {
    let mut family = with_options();
    let child = family.child.clone();
    assert!(!family.fixture.app.effort_pending(&child));

    apply(&mut family, settings("claude", Some("opus"), None));

    assert_eq!(
        set_configs(&family),
        [(ConfigId::new("model"), value("opus"))]
    );
    assert!(family.fixture.app.effort_pending(&child));
    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.effort, None);
}

#[test]
fn a_row_back_to_the_recorded_backend_needs_no_configured_backend_though_the_pending_one_differs() {
    let mut family = with_options();
    let child = family.child.clone();
    family
        .fixture
        .app
        .change_session(child.clone(), |moved| {
            moved.backend = backend_id("gone");
            moved.pending_settings = Some(settings("work", None, None));
        })
        .unwrap();
    let id = propose(&mut family, vec![(&child, wish(None, Some("opus"), None))]);

    let configured = approve(
        &mut family,
        &id,
        vec![(child.clone(), settings("gone", Some("opus"), None))],
    )
    .unwrap();

    assert_eq!(configured[0].outcome, ConfigOutcome::Applied);
    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.backend, backend_id("gone"));
    assert_eq!(session.model, Some(value("opus")));
    assert_eq!(session.pending_settings, None);
}

#[test]
fn pending_settings_that_fail_for_another_reason_at_load_are_dropped_too() {
    let store = MemoryStore::new();
    let mut family = family_on(store.clone());
    let (project, child) = (family.project.clone(), family.child.clone());
    // A session saved without history marks, whose history cannot be read when it loads.
    family
        .fixture
        .app
        .change_session(child.clone(), |waiting| {
            waiting.history = None;
            waiting.pending_settings = Some(settings("work", None, None));
        })
        .unwrap();
    store.set_corrupt_updates(true);

    // Both backends are configured when the app loads again, so the move is no error of its
    // own; telling whether the child has a history is.
    let (restarted, _dir) = restarted(family);

    let session = restarted.app.session(&child).unwrap();
    assert_eq!(session.backend, backend_id("claude"));
    assert_eq!(session.history, None);
    assert_eq!(session.pending_settings, None);
    assert_eq!(saved(&store, &project, &child).pending_settings, None);
    // The notice was appended to the history all the same; read it once the store reads again.
    store.set_corrupt_updates(false);
    let records = store.load_records(project, child).unwrap();
    let why = AppError::Store(crate::store::StoreError::Unavailable(
        "the history of this session could not be read when Partitur started".into(),
    ));
    assert_eq!(
        records.last(),
        Some(&TranscriptRecord::Notice(format!(
            "settings not applied: {why}"
        )))
    );
}

#[test]
fn an_archived_orchestrators_card_still_starts_syncs_and_wants_its_model_lists() {
    let mut family = with_options();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(&mut family, vec![(&child, wish(None, Some("opus"), None))]);
    family
        .fixture
        .app
        .change_session(parent.clone(), |archived| {
            archived.archived = Some(Archived { at: 9 });
        })
        .unwrap();

    let rows = family.fixture.app.settings_start(&parent, &id).unwrap();
    assert_eq!(rows.len(), 1);
    family
        .fixture
        .app
        .sync_settings_rows(&parent, &id, &rows)
        .unwrap();

    assert_eq!(probe_creates(&family).len(), 1);
}

/// A store queue that notes the session of every append, in order, and hands every command
/// on to the store.
struct AppendLog {
    store: MemoryStore,
    appended: Arc<std::sync::Mutex<Vec<SessionId>>>,
}

impl crate::StoreQueue for AppendLog {
    fn send(&self, command: crate::StoreCommand) {
        if let crate::StoreCommand::Append { session, .. } = &command {
            self.appended.lock().unwrap().push(session.clone());
        }
        crate::StoreQueue::send(&self.store, command);
    }
}

#[test]
fn pending_settings_apply_at_load_in_the_order_of_the_session_list() {
    let dir = project_dir(&[]);
    let project = crate::testing::discovered(&at(dir.path()));
    let gone = ChildSettings {
        backend: backend_id("gone"),
        model: None,
        effort: None,
        review: ReviewMode::None,
    };
    let sessions: Vec<_> = ["first", "second"]
        .iter()
        .zip(1..)
        .map(|(title, created)| {
            let mut session = crate::app::test_support::stored_session(&project, title, created);
            session.pending_settings = Some(gone.clone());
            session
        })
        .collect();
    let store = crate::app::test_support::store_with(&project, &sessions);
    let appended = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (backends, default) = crate::testing::single_claude();

    let _app = App::load(
        Box::new(RecordingBackend::new()),
        Box::new(store.clone()),
        Box::new(AppendLog {
            store: store.clone(),
            appended: Arc::clone(&appended),
        }),
        Box::new(crate::testing::MemoryGit::new()),
        Box::new(crate::testing::MemoryFiles::on_disk().with_settings_from(store.clone())),
        backends,
        default,
        crate::settings::GlobalSettings::default(),
        Box::new(crate::testing::FixedClock::default()),
    )
    .unwrap();

    // Each dropped setting leaves its notice, the first session's first.
    assert_eq!(
        *appended.lock().unwrap(),
        [sessions[0].id.clone(), sessions[1].id.clone()]
    );
}

/// A family on the host `host`, which offers the backends `remote` and `other`, while this
/// computer has only `claude`.
fn remote_family() -> Family {
    let (mut fixture, project) = remote_app();
    connect_host_offering(&mut fixture.app, &["remote", "other"]);
    let parent = attached_session(&mut fixture, &project, Scope::Project);
    let child = attached_child(&mut fixture, &project, &parent, "api", "API endpoint");
    Family {
        dir: project_dir(&[]),
        fixture,
        project,
        parent,
        child,
    }
}

#[test]
fn a_remote_childs_settings_are_about_its_hosts_backends() {
    let mut family = remote_family();
    let (parent, child) = (family.parent.clone(), family.child.clone());
    let id = propose(&mut family, vec![(&child, wish(Some("other"), None, None))]);
    let app = &mut family.fixture.app;

    let rows = app.settings_start(&parent, &id).unwrap();
    assert_eq!(rows[0].settings.backend, backend_id("other"));
    app.sync_settings_rows(&parent, &id, &rows).unwrap();
    let probe = family.fixture.backend.calls().pop();
    assert!(
        matches!(&probe, Some(Call::NewSession { backend, .. }) if *backend == backend_id("other")),
        "{probe:?}"
    );

    lose_host(&mut family.fixture.app);
    let choices = vec![(child.clone(), settings("other", None, None))];
    let refused = family
        .fixture
        .app
        .approve_settings(parent.clone(), id.clone(), choices.clone());
    assert!(matches!(refused, Err(AppError::NotConnected(_))));
    assert_eq!(settings_decision(&family, &id), None);

    connect_host_offering(&mut family.fixture.app, &["remote", "other"]);
    family
        .fixture
        .app
        .approve_settings(parent, id, choices)
        .unwrap();
    let app = &family.fixture.app;
    assert_eq!(app.session(&child).unwrap().backend, backend_id("other"));
}

/// The reasons approved settings were not applied, as the transcript of `session` tells them.
fn not_applied_notices(store: &MemoryStore, session: &Session) -> Vec<String> {
    store
        .load_records(session.project.clone(), session.id.clone())
        .unwrap()
        .into_iter()
        .filter_map(|record| match record {
            TranscriptRecord::Notice(text) if text.starts_with("settings not applied") => {
                Some(text)
            }
            _ => None,
        })
        .collect()
}

/// A stored session of `project` on `claude` with pending settings for `backend` and `opus`.
fn stored_waiting(project: &Project, title: &str, backend: &str) -> Session {
    let mut session = stored_session(project, title, 1);
    session.pending_settings = Some(settings(backend, Some("opus"), None));
    session
}

/// An app loaded over `store` that has only this computer's backend, `claude`, and no host.
fn loaded(store: &MemoryStore) -> Fixture {
    let (backends, default) = single_claude();
    fixture_on(store.clone(), backends, default)
}

#[test]
fn a_backend_change_approved_for_a_host_waits_from_load_until_the_host_is_connected() {
    let project = remote_project();
    let stays = stored_waiting(&project, "stays", "claude");
    let leaves = stored_waiting(&project, "leaves", "other");
    let store = store_with(&project, &[stays.clone(), leaves.clone()]);

    // Twice: settings that wait are still there after another start without the host.
    for _ in 0..2 {
        let fixture = loaded(&store);
        let kept = fixture.app.session(&stays.id).unwrap();
        assert_eq!(kept.pending_settings, None);
        assert_eq!(kept.model, Some(value("opus")));
        let waits = fixture.app.session(&leaves.id).unwrap();
        assert_eq!(waits.pending_settings, leaves.pending_settings);
        assert_eq!(waits.backend, backend_id("claude"));
        assert_eq!(saved(&store, &project.id, &leaves.id), *waits);
        assert_eq!(not_applied_notices(&store, &leaves), [""; 0]);
    }

    let mut fixture = loaded(&store);
    connect_host_offering(&mut fixture.app, &["claude", "other"]);

    let moved = fixture.app.session(&leaves.id).unwrap().clone();
    assert_eq!(moved.backend, backend_id("other"));
    assert_eq!(moved.model, Some(value("opus")));
    assert_eq!(moved.pending_settings, None);
    assert_eq!(saved(&store, &project.id, &leaves.id), moved);
    assert_eq!(not_applied_notices(&store, &leaves), [""; 0]);
}

#[test]
fn settings_that_waited_for_a_host_are_dropped_when_it_lacks_their_backend() {
    let project = remote_project();
    let leaves = stored_waiting(&project, "leaves", "other");
    let store = store_with(&project, std::slice::from_ref(&leaves));
    let mut fixture = loaded(&store);

    connect_host_offering(&mut fixture.app, &["claude"]);

    let left = fixture.app.session(&leaves.id).unwrap();
    assert_eq!(left.pending_settings, None);
    assert_eq!(left.backend, backend_id("claude"));
    assert_eq!(
        not_applied_notices(&store, &leaves),
        ["settings not applied: backend \"other\" is not configured"]
    );
}

/// Loses the host `host` and then ends the agent of `session`, as the host's end makes it.
fn lose_host_with(family: &mut Family, session: &SessionId) {
    lose_host(&mut family.fixture.app);
    family
        .fixture
        .app
        .apply_event(BackendEvent::SessionClosed {
            session: session.clone(),
            error: SessionFailure::AgentExited,
        })
        .unwrap();
}

#[test]
fn settings_approved_in_a_turn_the_lost_host_ended_apply_once_it_is_connected_again() {
    let mut family = remote_family();
    let child = family.child.clone();
    approved_mid_turn(&mut family, &settings("other", None, None));

    lose_host_with(&mut family, &child);

    let waits = family.fixture.app.session(&child).unwrap().clone();
    assert_eq!(waits.backend, backend_id("remote"));
    assert_eq!(waits.pending_settings, Some(settings("other", None, None)));
    assert_eq!(not_applied_notices(&family.fixture.store, &waits), [""; 0]);

    connect_host_offering(&mut family.fixture.app, &["remote", "other"]);

    let moved = family.fixture.app.session(&child).unwrap().clone();
    assert_eq!(moved.backend, backend_id("other"));
    assert_eq!(moved.pending_settings, None);
    let records = records_of(&family, &child);
    let calls = family.fixture.backend.calls().len();

    // Applied once: the next connection finds nothing that waits.
    lose_host(&mut family.fixture.app);
    connect_host_offering(&mut family.fixture.app, &["remote", "other"]);

    assert_eq!(*family.fixture.app.session(&child).unwrap(), moved);
    assert_eq!(records_of(&family, &child), records);
    assert_eq!(family.fixture.backend.calls().len(), calls);
}

/// Ends the turn of the child of [`remote_family`], whose `approved` settings waited for that,
/// when the connection to `host` is gone but the app has not heard of it: the port refuses the
/// first command.
fn turn_ends_as_the_host_is_lost(approved: &ChildSettings) -> Family {
    let mut family = remote_family();
    let child = family.child.clone();
    send(
        &mut family.fixture,
        &child,
        AgentUpdate::ConfigOptions(agent_options("sonnet")),
    );
    approved_mid_turn(&mut family, approved);
    let lost = NotConnected(crate::testing::host("host"));
    family.fixture.backend.fail_next_call_with(lost.into());
    send(
        &mut family.fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    family
}

#[test]
fn settings_the_port_refuses_as_the_host_was_just_lost_apply_once_it_is_connected_again() {
    // A new backend is refused as its agent is started, a new model as the agent is asked.
    for backend in ["other", "remote"] {
        let approved = settings(backend, Some("opus"), Some("low"));
        let mut family = turn_ends_as_the_host_is_lost(&approved);
        let child = family.child.clone();

        let waits = family.fixture.app.session(&child).unwrap().clone();
        assert_eq!(waits.pending_settings, Some(approved), "{backend}");
        assert_ne!(waits.model, Some(value("opus")), "{backend}");
        assert_eq!(not_applied_notices(&family.fixture.store, &waits), [""; 0]);
        assert_eq!(
            saved(&family.fixture.store, &family.project, &child),
            waits,
            "{backend}"
        );

        lose_host_with(&mut family, &child);
        connect_host_offering(&mut family.fixture.app, &["remote", "other"]);

        let applied = family.fixture.app.session(&child).unwrap();
        assert_eq!(applied.backend, backend_id(backend));
        assert_eq!(applied.model, Some(value("opus")), "{backend}");
        assert_eq!(applied.effort, Some(value("low")), "{backend}");
        assert_eq!(applied.pending_settings, None, "{backend}");
        assert_eq!(not_applied_notices(&family.fixture.store, applied), [""; 0]);
    }
}

#[test]
fn a_child_still_in_its_turn_when_its_host_connects_keeps_its_settings_until_the_turn_ends() {
    let mut family = remote_family();
    let child = family.child.clone();
    approved_mid_turn(&mut family, &settings("other", None, None));

    connect_host_offering(&mut family.fixture.app, &["remote", "other"]);

    let running = family.fixture.app.session(&child).unwrap();
    assert_eq!(running.backend, backend_id("remote"));
    assert_eq!(
        running.pending_settings,
        Some(settings("other", None, None))
    );

    send(
        &mut family.fixture,
        &child,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    let moved = family.fixture.app.session(&child).unwrap();
    assert_eq!(moved.backend, backend_id("other"));
    assert_eq!(moved.pending_settings, None);
}

#[test]
fn a_connected_host_applies_only_the_settings_that_waited_for_it() {
    let mut family = remote_family();
    let child = family.child.clone();
    let waiting = Some(settings("other", None, None));
    family
        .fixture
        .app
        .change_session(child.clone(), |changed| {
            changed.pending_settings = waiting.clone();
        })
        .unwrap();

    let links = crate::testing::RecordingHostLinks::new();
    let elsewhere = HostConfig {
        host: crate::testing::host("elsewhere"),
        ..host_config()
    };
    let hosts = vec![elsewhere.clone(), host_config()];
    let app = &mut family.fixture.app;
    app.set_hosts(Box::new(links.clone()), hosts);
    let facts = HostFacts {
        config_error: None,
        home: None,
        temp_dirs: Vec::new(),
        backends: Vec::new(),
        default: backend_id("remote"),
    };
    crate::testing::connect_host(app, &links, &elsewhere.host, facts);

    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.pending_settings, waiting);
    assert_eq!(session.backend, backend_id("remote"));
}

/// [`remote_family`] with a second child, `web`, whose host is lost while the first waits at an
/// open review with a follow-up its orchestrator queued. Settings that turn reviews off and move
/// to `other` wait for both children.
fn remote_waiting_at_review() -> (Family, SessionId) {
    let mut family = remote_family();
    let (project, parent, child) = (
        family.project.clone(),
        family.parent.clone(),
        family.child.clone(),
    );
    let web = attached_child(&mut family.fixture, &project, &parent, "web", "Web page");
    finish(&mut family.fixture, &child, "Committed.");
    open_review(&mut family);
    call_send_to_child(&mut family.fixture, &parent, &child, "Also add tests").unwrap();
    assert_eq!(deferred(&family.fixture.app, &child), 1);
    lose_host_with(&mut family, &child);
    let app = &mut family.fixture.app;
    app.set_status(child.clone(), Status::WaitingForYou)
        .unwrap();
    for waiting in [child, web.clone()] {
        app.change_session(waiting, |waiting| {
            waiting.pending_settings = Some(settings("other", None, None));
        })
        .unwrap();
    }
    (family, web)
}

#[test]
fn settings_that_waited_for_their_host_release_the_child_from_the_review_they_end() {
    let (mut family, _) = remote_waiting_at_review();
    let child = family.child.clone();

    connect_host_offering(&mut family.fixture.app, &["remote", "other"]);
    answer_files(&mut family.fixture);

    let session = family.fixture.app.session(&child).unwrap();
    assert_eq!(session.backend, backend_id("other"));
    assert_eq!(session.review, ReviewMode::None);
    assert_eq!(session.status, Status::Running);
    assert_eq!(deferred(&family.fixture.app, &child), 0);
}

#[test]
fn a_follow_up_one_child_cannot_send_holds_up_no_other_childs_settings() {
    let (mut family, web) = remote_waiting_at_review();
    let child = family.child.clone();
    // The first child's agent cannot be started for the follow-up its review held back.
    family.fixture.backend.fail_next_call();

    connect_host_offering(&mut family.fixture.app, &["remote", "other"]);

    for moved in [&child, &web] {
        let session = family.fixture.app.session(moved).unwrap();
        assert_eq!(session.backend, backend_id("other"));
        assert_eq!(session.pending_settings, None);
    }
    assert_ne!(status(&family.fixture.app, &child), Status::Running);
}
