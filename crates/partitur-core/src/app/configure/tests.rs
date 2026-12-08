#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::sync::Arc;

use crate::app::review::{REVIEWS_OFF_NOTE, review_instructions};
use crate::app::test_support::{
    Fixture, answer_files, attached_child, attached_session, backend_id, call_send_to_child,
    deferred, finish, fixture_on, last_prompt, orchestrate, project_dir, prompts, send, status,
    unattached_child,
};
use crate::app::tests::agent_options;
use crate::backend::{AgentUpdate, BackendEvent};
use crate::child_settings::{ChildSettings, ConfigOutcome};
use crate::ids::{
    BackendInfo, BackendSessionId, ConfigId, ConfigValueId, ProjectId, QuestionId, ReviewId,
    SessionId,
};
use crate::record::TranscriptRecord;
use crate::review::{OpenReview, ReviewDecision, ReviewMode, ReviewState};
use crate::session::{Scope, Status};
use crate::store::Store as _;
use crate::testing::{Call, GitCall, MemoryStore, RecordingReply, settle};
use crate::tool_call::{PartiturTool, ToolCall};
use crate::tools::REVIEWS_OFF;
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
    let backends = ["claude", "work"]
        .into_iter()
        .map(|name| BackendInfo {
            id: backend_id(name),
            name: name.into(),
            command: format!("agent-{name}"),
        })
        .collect();
    let dir = project_dir(&["api", "web"]);
    let mut fixture = fixture_on(MemoryStore::new(), backends, backend_id("claude"));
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
    family.fixture.app.forget_live(&child);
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
    family.fixture.app.forget_live(&child);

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
    let (child, _) = unattached_child(&mut family.fixture, &family.project, &parent);
    family.child = child;

    let outcome = apply(&mut family, settings("work", None, None));

    // The create on `claude` is forgotten and one on `work` takes its place.
    assert_eq!(outcome, ConfigOutcome::Applied);
    assert!(matches!(
        family.fixture.backend.calls().last(),
        Some(Call::NewSession { backend, .. }) if *backend == backend_id("work")
    ));
    create_answered(&mut family, Vec::new());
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
