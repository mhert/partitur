#![allow(clippy::disallowed_methods)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::PathBuf;

use tempfile::TempDir;

use super::ProbeWant;
use crate::app::AppError;
use crate::app::test_support::{
    Fixture, attached_session, backend_id, closed, fixture_on, project_dir, proposal_settings,
    repository,
};
use crate::backend::{
    AgentUpdate, BackendEvent, ConfigCategory, ConfigChoice, ConfigOption, SessionFailure,
};
use crate::clock::Clock as _;
use crate::ids::{BackendInfo, BackendSessionId, ConfigId, ConfigValueId, RequestId, SessionId};
use crate::proposal_settings::CACHE_TTL;
use crate::session::Scope;
use crate::testing::{Call, MemoryStore};
use crate::tool_call::ToolRole;
use crate::tool_notes::ToolNotes;

/// A project with the repositories `api` and `web`, opened in an app whose one backend is
/// `claude-main`, and a proposer session on it; the project's settings restrict the models to
/// `models` where given.
fn proposer(models: Option<&[&str]>) -> (TempDir, Fixture, SessionId) {
    let store = MemoryStore::new();
    store.set_default_settings(proposal_settings(None, models));
    let dir = project_dir(&["api", "web"]);
    let backends = vec![BackendInfo {
        id: backend_id("claude-main"),
        name: "claude-main".into(),
        command: "agent-claude-main".into(),
    }];
    let mut fixture = fixture_on(store, backends, backend_id("claude-main"));
    let project = fixture.open(dir.path());
    let session = attached_session(&mut fixture, &project, Scope::Project);
    (dir, fixture, session)
}

/// A row of `session` on `claude-main` in `repo` that runs `model`, where given.
fn want(session: &SessionId, repo: &str, model: Option<&str>) -> ProbeWant {
    ProbeWant {
        session: session.clone(),
        backend: backend_id("claude-main"),
        repository: repository(repo),
        model: model.map(ConfigValueId::new),
    }
}

/// The `new_session` calls the backend received: session, backend, folder and role.
fn creates(fixture: &Fixture) -> Vec<(RequestId, SessionId, String, PathBuf, ToolRole)> {
    fixture
        .backend
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            Call::NewSession {
                request,
                session,
                backend,
                cwd,
                role,
            } => Some((request, session, backend.as_str().to_owned(), cwd, role)),
            _ => None,
        })
        .collect()
}

/// The `set_config` calls the backend received: session, option and value.
fn set_configs(fixture: &Fixture) -> Vec<(SessionId, String, String)> {
    fixture
        .backend
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            Call::SetConfig {
                session,
                option,
                value,
            } => Some((
                session,
                option.as_str().to_owned(),
                value.as_str().to_owned(),
            )),
            _ => None,
        })
        .collect()
}

/// The choices with the ids `ids`, each named as its id.
fn choices(ids: &[&str]) -> Vec<ConfigChoice> {
    ids.iter()
        .map(|id| ConfigChoice {
            id: ConfigValueId::new(*id),
            name: (*id).into(),
        })
        .collect()
}

/// The options of an agent running `model` of `models` with the `efforts` it offers.
fn options(models: &[&str], model: &str, efforts: &[&str]) -> Vec<ConfigOption> {
    let mut options = vec![ConfigOption {
        id: ConfigId::new("model"),
        name: "Model".into(),
        category: ConfigCategory::Model,
        current: ConfigValueId::new(model),
        choices: choices(models),
    }];
    if let Some(first) = efforts.first() {
        options.push(ConfigOption {
            id: ConfigId::new("effort"),
            name: "Effort".into(),
            category: ConfigCategory::Effort,
            current: ConfigValueId::new(*first),
            choices: choices(efforts),
        });
    }
    options
}

/// Lets `claude-main` report the `models`, `model` in use with the `efforts` it offers.
fn cache(fixture: &mut Fixture, models: &[&str], model: &str, efforts: &[&str]) {
    let now = fixture.clock.now();
    fixture.app.model_cache.record(
        &backend_id("claude-main"),
        &options(models, model, efforts),
        now,
    );
}

/// The probe the last `new_session` started, and its request.
fn probe(fixture: &Fixture) -> (RequestId, SessionId) {
    let (request, session, ..) = creates(fixture).pop().unwrap();
    (request, session)
}

/// Answers the probe's create with `config`.
fn created(fixture: &mut Fixture, config: Vec<ConfigOption>) -> SessionId {
    let (request, session) = probe(fixture);
    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: session.clone(),
            backend_session: BackendSessionId::new("probe"),
            config,
        })
        .unwrap();
    session
}

/// Feeds the app `update` of `session`.
fn update(fixture: &mut Fixture, session: &SessionId, update: AgentUpdate) {
    fixture
        .app
        .apply_event(BackendEvent::Update {
            session: session.clone(),
            update,
        })
        .unwrap();
}

/// Whether the card of `session` shows `claude-main`'s models as loading.
fn models_loading(fixture: &Fixture, session: &SessionId) -> bool {
    fixture
        .app
        .proposal_options(session, &backend_id("claude-main"), None)
        .unwrap()
        .models_loading
}

/// Whether the card of `session` shows the efforts of `model` as loading.
fn efforts_loading(fixture: &Fixture, session: &SessionId, model: &str) -> bool {
    fixture
        .app
        .proposal_options(
            session,
            &backend_id("claude-main"),
            Some(&ConfigValueId::new(model)),
        )
        .unwrap()
        .efforts_loading
}

/// The ids of `choices`.
fn ids(choices: Option<&[ConfigChoice]>) -> Option<Vec<String>> {
    choices.map(|choices| {
        choices
            .iter()
            .map(|choice| choice.id.as_str().to_owned())
            .collect()
    })
}

#[test]
fn one_probe_per_backend() {
    let (dir, mut fixture, session) = proposer(None);
    let before = creates(&fixture).len();
    let wants = [want(&session, "api", None), want(&session, "web", None)];

    fixture.app.sync_probes(&wants);
    fixture.app.sync_probes(&wants);

    let started = creates(&fixture).split_off(before);
    assert_eq!(started.len(), 1);
    let (_, _, backend, cwd, role) = &started[0];
    assert_eq!(backend, "claude-main");
    assert_eq!(*cwd, dir.path().join("api"));
    assert_eq!(*role, ToolRole::Plain);
}

#[test]
fn no_probe_while_the_cache_knows_the_lists() {
    let (_dir, mut fixture, session) = proposer(None);
    cache(&mut fixture, &["opus", "sonnet"], "opus", &["low"]);
    let before = creates(&fixture).len();

    fixture.app.sync_probes(&[
        want(&session, "api", Some("opus")),
        want(&session, "api", None),
    ]);

    assert_eq!(creates(&fixture).len(), before);
    assert!(!models_loading(&fixture, &session));
}

#[test]
fn a_wanted_model_without_cached_efforts_starts_a_probe() {
    let (_dir, mut fixture, session) = proposer(None);
    cache(&mut fixture, &["opus", "sonnet"], "opus", &["low"]);
    let before = creates(&fixture).len();

    fixture
        .app
        .sync_probes(&[want(&session, "api", Some("sonnet"))]);

    assert_eq!(creates(&fixture).len(), before + 1);
}

#[test]
fn a_restricted_backend_still_probes_for_efforts() {
    let (_dir, mut fixture, session) = proposer(Some(&["claude-main/opus"]));
    let before = creates(&fixture).len();

    fixture
        .app
        .sync_probes(&[want(&session, "api", Some("opus"))]);

    assert_eq!(creates(&fixture).len(), before + 1);
    assert!(!models_loading(&fixture, &session));
    assert!(efforts_loading(&fixture, &session, "opus"));
}

#[test]
fn the_probes_lists_fill_the_cache() {
    let (_dir, mut fixture, session) = proposer(None);
    fixture.app.sync_probes(&[want(&session, "api", None)]);
    assert!(models_loading(&fixture, &session));

    created(
        &mut fixture,
        options(&["opus", "sonnet"], "opus", &["low", "high"]),
    );

    let main = backend_id("claude-main");
    assert_eq!(
        ids(fixture.app.cached_models(&main)),
        Some(vec!["opus".to_owned(), "sonnet".to_owned()])
    );
    assert_eq!(
        ids(fixture
            .app
            .cached_efforts(&main, &ConfigValueId::new("opus"))),
        Some(vec!["low".to_owned(), "high".to_owned()])
    );
    assert!(!models_loading(&fixture, &session));
}

#[test]
fn a_wanted_models_efforts_are_asked_once() {
    let (_dir, mut fixture, session) = proposer(None);
    let wants = [
        want(&session, "api", Some("sonnet")),
        want(&session, "web", Some("haiku")),
    ];
    fixture.app.sync_probes(&wants);
    let probe = created(
        &mut fixture,
        options(&["opus", "sonnet", "haiku"], "opus", &["low", "high"]),
    );

    fixture.app.sync_probes(&wants);
    fixture.app.sync_probes(&wants);

    assert_eq!(
        set_configs(&fixture),
        [(probe.clone(), "model".to_owned(), "sonnet".to_owned())]
    );
    assert!(efforts_loading(&fixture, &session, "sonnet"));
    assert!(!efforts_loading(&fixture, &session, "opus"));
    assert!(efforts_loading(&fixture, &session, "haiku"));

    update(
        &mut fixture,
        &probe,
        AgentUpdate::ConfigOptions(options(&["opus", "sonnet", "haiku"], "sonnet", &["medium"])),
    );

    assert_eq!(
        ids(fixture
            .app
            .cached_efforts(&backend_id("claude-main"), &ConfigValueId::new("sonnet"))),
        Some(vec!["medium".to_owned()])
    );
    assert!(!efforts_loading(&fixture, &session, "sonnet"));
    fixture.app.sync_probes(&wants);
    assert_eq!(
        set_configs(&fixture).last(),
        Some(&(probe, "model".to_owned(), "haiku".to_owned()))
    );
}

#[test]
fn a_refused_model_is_not_asked_again() {
    let (_dir, mut fixture, session) = proposer(None);
    let wants = [want(&session, "api", Some("sonnet"))];
    fixture.app.sync_probes(&wants);
    let probe = created(&mut fixture, options(&["opus"], "opus", &["low"]));
    fixture.app.sync_probes(&wants);

    update(
        &mut fixture,
        &probe,
        AgentUpdate::ConfigRejected {
            option: ConfigId::new("model"),
            value: ConfigValueId::new("sonnet"),
            error: "no such model".into(),
        },
    );
    fixture.app.sync_probes(&wants);

    assert!(!efforts_loading(&fixture, &session, "sonnet"));
    assert_eq!(set_configs(&fixture).len(), 1);
}

#[test]
fn a_rejection_of_another_option_leaves_the_question_out() {
    let (_dir, mut fixture, session) = proposer(None);
    let wants = [want(&session, "api", Some("sonnet"))];
    fixture.app.sync_probes(&wants);
    let probe = created(&mut fixture, options(&["opus"], "opus", &["low"]));
    fixture.app.sync_probes(&wants);

    update(
        &mut fixture,
        &probe,
        AgentUpdate::ConfigRejected {
            option: ConfigId::new("effort"),
            value: ConfigValueId::new("sonnet"),
            error: "no such effort".into(),
        },
    );

    assert!(efforts_loading(&fixture, &session, "sonnet"));
    fixture.app.sync_probes(&wants);
    assert_eq!(set_configs(&fixture).len(), 1);
}

#[test]
fn an_answer_under_another_spelling_settles_the_model() {
    let (_dir, mut fixture, session) = proposer(None);
    let wants = [want(&session, "api", Some("opus"))];
    fixture.app.sync_probes(&wants);
    let probe = created(&mut fixture, options(&["claude-opus"], "sonnet", &["low"]));
    fixture.app.sync_probes(&wants);

    update(
        &mut fixture,
        &probe,
        AgentUpdate::ConfigOptions(options(&["claude-opus"], "claude-opus", &["high"])),
    );
    fixture.app.sync_probes(&wants);
    fixture.app.sync_probes(&wants);

    assert_eq!(set_configs(&fixture).len(), 1);
    assert!(!efforts_loading(&fixture, &session, "opus"));
}

#[test]
fn an_unprompted_answer_sends_no_second_question() {
    let (_dir, mut fixture, session) = proposer(None);
    let wants = [want(&session, "api", Some("sonnet"))];
    fixture.app.sync_probes(&wants);
    let probe = created(&mut fixture, options(&["opus", "sonnet"], "opus", &["low"]));
    fixture.app.sync_probes(&wants);

    update(
        &mut fixture,
        &probe,
        AgentUpdate::ConfigOptions(options(&["opus", "sonnet"], "opus", &["low"])),
    );
    fixture.app.sync_probes(&wants);

    assert_eq!(set_configs(&fixture).len(), 1);
}

#[test]
fn an_unwanted_probe_is_closed() {
    let (_dir, mut fixture, session) = proposer(None);
    let wants = [want(&session, "api", None)];
    fixture.app.sync_probes(&wants);
    let (_, first) = probe(&fixture);

    fixture.app.sync_probes(&[]);

    assert_eq!(closed(&fixture.backend), std::slice::from_ref(&first));
    assert!(!models_loading(&fixture, &session));
    let late = fixture.app.apply_event(BackendEvent::SessionClosed {
        session: first.clone(),
        error: SessionFailure::AgentExited,
    });
    assert!(late.is_ok());
    let before = creates(&fixture).len();
    fixture.app.sync_probes(&wants);
    assert_eq!(creates(&fixture).len(), before + 1);
    assert_ne!(probe(&fixture).1, first);
}

#[test]
fn a_failed_probe_is_not_restarted_while_wanted() {
    let (_dir, mut fixture, session) = proposer(None);
    let wants = [want(&session, "api", Some("opus"))];
    fixture.app.sync_probes(&wants);
    let (request, failing) = probe(&fixture);

    fixture
        .app
        .apply_event(BackendEvent::RequestFailed {
            request,
            session: failing.clone(),
            error: SessionFailure::RequestFailed("no agent".into()),
        })
        .unwrap();

    assert!(!models_loading(&fixture, &session));
    assert!(!efforts_loading(&fixture, &session, "opus"));
    let before = creates(&fixture).len();
    fixture.app.sync_probes(&wants);
    assert_eq!(creates(&fixture).len(), before);

    fixture.app.sync_probes(&[]);
    assert!(closed(&fixture.backend).is_empty());
    fixture.app.sync_probes(&wants);
    assert_eq!(creates(&fixture).len(), before + 1);
}

#[test]
fn a_closed_probe_fails() {
    let (_dir, mut fixture, session) = proposer(None);
    let wants = [want(&session, "api", Some("opus"))];
    fixture.app.sync_probes(&wants);
    let (_, probe) = probe(&fixture);
    assert!(models_loading(&fixture, &session));
    assert!(efforts_loading(&fixture, &session, "opus"));

    fixture
        .app
        .apply_event(BackendEvent::SessionClosed {
            session: probe,
            error: SessionFailure::AgentExited,
        })
        .unwrap();

    assert!(!models_loading(&fixture, &session));
    fixture.app.sync_probes(&[]);
    assert!(closed(&fixture.backend).is_empty());
}

#[test]
fn a_probe_that_cannot_be_queued_fails() {
    let (_dir, mut fixture, session) = proposer(None);
    let wants = [want(&session, "api", None)];
    let before = creates(&fixture).len();
    fixture.backend.fail_next_call();

    fixture.app.sync_probes(&wants);
    fixture.app.sync_probes(&wants);

    assert_eq!(creates(&fixture).len(), before + 1);
    assert!(!models_loading(&fixture, &session));
}

#[test]
fn a_question_that_cannot_be_queued_fails_the_probe() {
    let (_dir, mut fixture, session) = proposer(None);
    let wants = [want(&session, "api", Some("sonnet"))];
    fixture.app.sync_probes(&wants);
    let probe = created(&mut fixture, options(&["opus", "sonnet"], "opus", &["low"]));
    fixture.backend.fail_next_call();

    fixture.app.sync_probes(&wants);
    fixture.app.sync_probes(&wants);

    assert_eq!(set_configs(&fixture).len(), 1);
    assert!(!efforts_loading(&fixture, &session, "sonnet"));
    fixture.app.sync_probes(&[]);
    assert_eq!(closed(&fixture.backend), std::slice::from_ref(&probe));
}

#[test]
fn a_probe_without_a_model_option_asks_nothing() {
    let (_dir, mut fixture, session) = proposer(None);
    let wants = [want(&session, "api", Some("sonnet"))];
    fixture.app.sync_probes(&wants);
    let before = creates(&fixture).len();
    let probe = created(&mut fixture, Vec::new());

    assert_eq!(closed(&fixture.backend), std::slice::from_ref(&probe));
    fixture.app.sync_probes(&wants);

    assert!(set_configs(&fixture).is_empty());
    assert_eq!(creates(&fixture).len(), before);
    assert!(!models_loading(&fixture, &session));
    assert!(!efforts_loading(&fixture, &session, "sonnet"));
    fixture.app.sync_probes(&[]);
    assert_eq!(closed(&fixture.backend), std::slice::from_ref(&probe));
}

#[test]
fn a_ready_probe_starts_again_once_its_lists_expired() {
    let (_dir, mut fixture, session) = proposer(None);
    let wants = [want(&session, "api", None)];
    fixture.app.sync_probes(&wants);
    let first = created(&mut fixture, options(&["opus", "sonnet"], "opus", &["low"]));
    fixture.app.sync_probes(&wants);
    let before = creates(&fixture).len();

    fixture.clock.advance(CACHE_TTL + 1);
    fixture.app.sync_probes(&wants);

    assert_eq!(creates(&fixture).len(), before + 1);
    assert_eq!(closed(&fixture.backend), std::slice::from_ref(&first));
    assert!(models_loading(&fixture, &session));
    let late = fixture.app.apply_event(BackendEvent::SessionClosed {
        session: first,
        error: SessionFailure::AgentExited,
    });
    assert!(late.is_ok());
    created(&mut fixture, options(&["opus", "sonnet"], "opus", &["low"]));
    assert!(!models_loading(&fixture, &session));
    fixture.app.sync_probes(&wants);
    assert_eq!(creates(&fixture).len(), before + 1);
}

#[test]
fn an_expired_efforts_list_is_asked_again_by_a_fresh_probe() {
    let (_dir, mut fixture, session) = proposer(None);
    let wants = [want(&session, "api", Some("sonnet"))];
    fixture.app.sync_probes(&wants);
    let first = created(&mut fixture, options(&["opus", "sonnet"], "opus", &["low"]));
    fixture.app.sync_probes(&wants);
    update(
        &mut fixture,
        &first,
        AgentUpdate::ConfigOptions(options(&["opus", "sonnet"], "sonnet", &["high"])),
    );

    fixture.clock.advance(CACHE_TTL + 1);
    fixture.app.sync_probes(&wants);
    let second = created(&mut fixture, options(&["opus", "sonnet"], "opus", &["low"]));
    fixture.app.sync_probes(&wants);

    assert_ne!(first, second);
    assert_eq!(
        set_configs(&fixture),
        [
            (first, "model".to_owned(), "sonnet".to_owned()),
            (second, "model".to_owned(), "sonnet".to_owned())
        ]
    );
    assert!(efforts_loading(&fixture, &session, "sonnet"));
}

#[test]
fn a_probe_starts_again_at_most_once_a_day() {
    let (_dir, mut fixture, session) = proposer(None);
    let wants = [want(&session, "api", Some("sonnet"))];
    fixture.app.sync_probes(&wants);
    let probe = created(&mut fixture, options(&["opus"], "opus", &["low"]));
    fixture.app.sync_probes(&wants);
    update(
        &mut fixture,
        &probe,
        AgentUpdate::ConfigRejected {
            option: ConfigId::new("model"),
            value: ConfigValueId::new("sonnet"),
            error: "no such model".into(),
        },
    );
    let before = creates(&fixture).len();

    fixture.app.sync_probes(&wants);
    fixture.clock.advance(CACHE_TTL);
    fixture.app.sync_probes(&wants);

    assert_eq!(creates(&fixture).len(), before);
    assert!(closed(&fixture.backend).is_empty());
    fixture.clock.advance(1);
    fixture.app.sync_probes(&wants);
    assert_eq!(creates(&fixture).len(), before + 1);
    assert_eq!(closed(&fixture.backend), [probe]);
}

#[test]
fn a_probe_waiting_for_an_answer_is_not_started_again() {
    let (_dir, mut fixture, session) = proposer(None);
    let wants = [want(&session, "api", Some("sonnet"))];
    fixture.app.sync_probes(&wants);
    created(&mut fixture, options(&["opus", "sonnet"], "opus", &["low"]));
    fixture.app.sync_probes(&wants);
    let before = creates(&fixture).len();

    fixture.clock.advance(CACHE_TTL + 1);
    fixture.app.sync_probes(&wants);

    assert_eq!(creates(&fixture).len(), before);
    assert!(closed(&fixture.backend).is_empty());
}

#[test]
fn an_old_probe_whose_lists_are_fresh_is_kept() {
    let (_dir, mut fixture, session) = proposer(None);
    let wants = [want(&session, "api", Some("opus"))];
    fixture.app.sync_probes(&wants);
    created(&mut fixture, options(&["opus", "sonnet"], "opus", &["low"]));
    fixture.app.sync_probes(&wants);
    let before = creates(&fixture).len();

    fixture.clock.advance(CACHE_TTL + 1);
    cache(&mut fixture, &["opus", "sonnet"], "opus", &["low"]);
    fixture.app.sync_probes(&wants);

    assert_eq!(creates(&fixture).len(), before);
    assert!(closed(&fixture.backend).is_empty());
}

#[test]
fn a_want_whose_folder_is_unknown_starts_no_probe() {
    let (_dir, mut fixture, session) = proposer(None);
    let before = creates(&fixture).len();

    fixture.app.sync_probes(&[
        want(&SessionId::new(), "api", None),
        want(&session, "nowhere", None),
    ]);
    assert_eq!(creates(&fixture).len(), before);

    fixture
        .app
        .sync_probes(&[want(&session, "nowhere", None), want(&session, "web", None)]);
    let (.., cwd, _) = creates(&fixture).pop().unwrap();
    assert!(cwd.ends_with("web"));
}

#[test]
fn a_probe_stays_out_of_the_sessions() {
    let (_dir, mut fixture, session) = proposer(None);
    fixture.app.set_tool_notes(ToolNotes::default());
    let sessions = fixture.app.sessions.len();
    let tree = fixture.app.tree();
    fixture.app.sync_probes(&[want(&session, "api", None)]);

    let probe = created(&mut fixture, options(&["opus"], "opus", &["low"]));
    update(&mut fixture, &probe, AgentUpdate::AgentText("hello".into()));
    fixture
        .app
        .apply_event(BackendEvent::SessionLoaded {
            request: RequestId(999),
            session: probe.clone(),
            config: Vec::new(),
        })
        .unwrap();

    assert_eq!(fixture.app.sessions.len(), sessions);
    assert_eq!(fixture.app.tree(), tree);
    assert_eq!(fixture.app.tool_notes.note(&probe), None);
    assert!(fixture.app.session(&probe).is_err());
    assert!(!fixture.store.has_records(&probe));
    assert_eq!(fixture.store.project_of(&probe), None);
}

#[test]
fn an_unknown_session_is_no_probe() {
    let (_dir, mut fixture, _session) = proposer(None);
    let stranger = SessionId::new();

    assert!(!fixture.app.is_probe(&stranger));
    assert_eq!(fixture.app.probe_backend_of(&stranger), None);
    assert!(matches!(
        fixture.app.probe_event(BackendEvent::SessionClosed {
            session: stranger,
            error: SessionFailure::AgentExited,
        }),
        Err(AppError::UnknownSession(_))
    ));
}
