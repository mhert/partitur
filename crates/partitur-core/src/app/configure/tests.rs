#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::sync::Arc;

use crate::app::reviews::{REVIEWS_OFF_NOTE, review_instructions};
use crate::app::test_support::{
    CHECKPOINT, Fixture, answer_files, app_on, at_task_four, attached_child, attached_session,
    backend_id, call_propose, call_send_to_child, call_tool, decision, deferred, end_with,
    ended_at_checkpoint, finish, fixture_on, last_prompt, orchestrate, project_dir, prompts,
    proposal_id, proposal_settings, proposed, reach_checkpoint, read_request, repository, saved,
    select, send, status, two_children, unattached_child,
};
use crate::app::tests::agent_options;
use crate::app::{App, AppError};
use crate::archive::Archived;
use crate::backend::{AgentUpdate, BackendEvent, PromptContent, SessionFailure, StopReason};
use crate::backend::{Decision, OrchestratorTool};
use crate::child_settings::{ChildSettings, ConfigOutcome};
use crate::child_settings::{ConfiguredChild, ProposedSettings};
use crate::clock::Clock as _;
use crate::ids::ProposalId;
use crate::ids::{
    BackendInfo, BackendSessionId, ConfigId, ConfigValueId, PermissionId, PermissionOptionId,
    ProjectId, QuestionId, ReviewId, SessionId,
};
use crate::orchestrator::{rejection_prompt, settings_prompt};
use crate::proposal_settings::{Picked, Suggested};
use crate::record::TranscriptRecord;
use crate::review::{OpenReview, ReviewDecision, ReviewMode, ReviewState};
use crate::session::{Scope, Status};
use crate::store::Store as _;
use crate::testing::{Call, GitCall, MemoryStore, RecordingBackend, RecordingReply, settle};
use crate::tool_call::{PartiturTool, ToolCall, ToolRole};
use crate::tools::REVIEWS_OFF;
use crate::transcript::Entry;
use crate::workflow::Decider;

/// An open project whose app knows the backends `claude` and `work`, with an attached
/// orchestrator and an attached, idle child of it in `api` on `claude`.
struct Family {
    _dir: tempfile::TempDir,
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
    let project = fixture.open(dir.path());
    let parent = attached_session(&mut fixture, &project, Scope::Project);
    let child = attached_child(&mut fixture, &project, &parent, "api", "API endpoint");
    Family {
        _dir: dir,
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
    assert!(last_prompt(&family.fixture.backend, &child).starts_with(each_unit));
    finish(&mut family.fixture, &child, "Done.");
    assert!(!last_prompt(&family.fixture.backend, &child).starts_with(each_unit));

    apply(&mut family, settings("claude", None, None));
    finish(&mut family.fixture, &child, "Done.");
    assert!(last_prompt(&family.fixture.backend, &child).starts_with(REVIEWS_OFF_NOTE));
    finish(&mut family.fixture, &child, "Done.");
    assert!(!last_prompt(&family.fixture.backend, &child).starts_with(REVIEWS_OFF_NOTE));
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
    assert_eq!(prompt.matches(at_end).count(), 1);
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
    assert!(prompt.starts_with(REVIEWS_OFF_NOTE), "{prompt}");
    assert!(prompt.ends_with("Also add tests"), "{prompt}");
    assert_eq!(status(&family.fixture.app, &child), Status::Running);
}

#[test]
fn superseding_the_review_leaves_the_child_done_as_a_cancelled_question_does() {
    let mut family = waiting_at_review();
    let child = family.child.clone();
    let calls = family.fixture.backend.calls().len();

    apply(&mut family, settings("claude", None, None));

    assert_eq!(status(&family.fixture.app, &child), Status::Done);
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
        settings_prompt(&expected)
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
        rejection_prompt(Some("not now"))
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
    family
        .fixture
        .app
        .probes
        .remember(&backend_id("work"), &agent_options("opus"), now);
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
    assert!(wake.ends_with("· applies when its turn ends"), "{wake}");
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
    assert!(wake.ends_with("· unchanged"), "{wake}");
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
            "child result · api · API endpoint\nsession {child}\nsettings applied: claude · opus · agent default · review none\n"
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
            "child waits · api · API endpoint\nsession {child}\n{CHECKPOINT} · waits at its checkpoint\nsettings applied: claude · opus · high · review none\n"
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
        wait.starts_with("child waits · api · API endpoint\n")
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
            && result.ends_with("Continued."),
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
fn a_backend_switch_keeps_a_done_or_failed_child_so() {
    for kept in [Status::Done, Status::Failed] {
        let mut family = with_options();
        let child = family.child.clone();
        family.fixture.app.set_status(child.clone(), kept).unwrap();

        let outcome = apply(&mut family, settings("work", None, None));

        assert_eq!(outcome, ConfigOutcome::Applied);
        let app = &family.fixture.app;
        assert_eq!(app.session(&child).unwrap().backend, backend_id("work"));
        assert_eq!(status(app, &child), kept);
    }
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
fn probe_creates(family: &Family) -> Vec<(SessionId, String, std::path::PathBuf, ToolRole)> {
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
    assert!(cwd.ends_with("api"), "{cwd:?}");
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
    assert!(family.fixture.app.cached_models(&work).is_none());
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
fn rejecting_the_last_undecided_proposal_of_children_leaves_the_orchestrator_idle() {
    let (status, waiting) = status_after_rejecting_while_asked(true, false, false);

    assert_eq!(status, Status::Idle);
    assert_eq!(waiting, 1);
}

#[test]
fn rejecting_a_proposal_of_children_beside_an_undecided_settings_proposal_keeps_waiting() {
    let (status, waiting) = status_after_rejecting_while_asked(true, true, false);

    assert_eq!(status, Status::WaitingForYou);
    assert_eq!(waiting, 1);
}

#[test]
fn rejecting_the_last_undecided_settings_proposal_leaves_the_orchestrator_idle() {
    let (status, waiting) = status_after_rejecting_while_asked(false, true, true);

    assert_eq!(status, Status::Idle);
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
    let Family {
        _dir: dir, fixture, ..
    } = family;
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
    assert!(second.ends_with("Tests added."), "{second}");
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
            && result.ends_with("Tests added."),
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
