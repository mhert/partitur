#![allow(clippy::disallowed_methods)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::machine_path::{Machine, MachinePath};
use crate::testing::at;
use tempfile::TempDir;

use crate::app::AppError;
use crate::app::test_support::{
    Fixture, answer_files, attached_session, backend_id, choice, closed, fixture_on, project_dir,
    proposal_id, proposal_settings, proposed, select, send,
};
use crate::app::{Approval, ChildChoice};
use crate::backend::{
    AgentUpdate, BackendEvent, ConfigCategory, ConfigChoice, ConfigOption, SessionFailure,
};
use crate::clock::Clock as _;
use crate::ids::{
    BackendInfo, BackendSessionId, ConfigId, ConfigValueId, ProposalId, RequestId, SessionId,
};
use crate::proposal_settings::CACHE_TTL;
use crate::record::TranscriptRecord;
use crate::session::{BranchChoice, BranchMode, Scope};
use crate::testing::{Call, MemoryStore, repo_info, settle};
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
    let project = fixture.open(&at(dir.path()));
    let session = attached_session(&mut fixture, &project, Scope::Project);
    (dir, fixture, session)
}

/// A row in `repo` on `claude-main` that runs `model`, where given, and works on the
/// repository as it is checked out, so that checking it reads no git.
fn row(repo: &str, model: Option<&str>) -> ChildChoice {
    ChildChoice {
        backend: backend_id("claude-main"),
        model: model.map(ConfigValueId::new),
        branch: BranchChoice {
            mode: BranchMode::CheckedOut,
            ..BranchChoice::default()
        },
        ..choice(repo, "Do it", "", false)
    }
}

/// Lets the card of `session`'s one undecided proposal check `children`; the proposal is
/// recorded first when the session has none.
fn check(
    fixture: &mut Fixture,
    session: &SessionId,
    children: &[ChildChoice],
) -> Result<(), AppError> {
    let pending = fixture
        .app
        .undecided
        .proposals_of(session)
        .into_iter()
        .next();
    let proposal = if let Some(proposal) = pending {
        proposal
    } else {
        fixture
            .app
            .record_proposal(session, vec![proposed("api", "Do it", "")])?;
        proposal_id(&fixture.app, session)
    };
    fixture
        .app
        .check_split(session, &proposal, children)
        .map(drop)
}

/// Lets the card of `session` check one [`row`] per `(repository, model)` of `rows`.
fn rows(
    fixture: &mut Fixture,
    session: &SessionId,
    rows: &[(&str, Option<&str>)],
) -> Result<(), AppError> {
    let children: Vec<ChildChoice> = rows.iter().map(|(repo, model)| row(repo, *model)).collect();
    check(fixture, session, &children)
}

/// The `new_session` calls the backend received: session, backend, folder and role.
fn creates(fixture: &Fixture) -> Vec<(RequestId, SessionId, String, MachinePath, ToolRole)> {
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
    fixture.app.probes.remember(
        &Machine::Local,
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
    let wanted = [("api", None), ("web", None)];

    rows(&mut fixture, &session, &wanted).unwrap();
    rows(&mut fixture, &session, &wanted).unwrap();

    let started = creates(&fixture).split_off(before);
    assert_eq!(started.len(), 1);
    let (_, _, backend, cwd, role) = &started[0];
    assert_eq!(backend, "claude-main");
    assert_eq!(*cwd, at(dir.path().join("api")));
    assert_eq!(*role, ToolRole::Plain);
}

#[test]
fn no_probe_while_the_cache_knows_the_lists() {
    let (_dir, mut fixture, session) = proposer(None);
    cache(&mut fixture, &["opus", "sonnet"], "opus", &["low"]);
    let before = creates(&fixture).len();

    rows(
        &mut fixture,
        &session,
        &[("api", Some("opus")), ("api", None)],
    )
    .unwrap();

    assert_eq!(creates(&fixture).len(), before);
    assert!(!models_loading(&fixture, &session));
}

#[test]
fn a_wanted_model_without_cached_efforts_starts_a_probe() {
    let (_dir, mut fixture, session) = proposer(None);
    cache(&mut fixture, &["opus", "sonnet"], "opus", &["low"]);
    let before = creates(&fixture).len();

    rows(&mut fixture, &session, &[("api", Some("sonnet"))]).unwrap();

    assert_eq!(creates(&fixture).len(), before + 1);
}

#[test]
fn a_restricted_backend_still_probes_for_efforts() {
    let (_dir, mut fixture, session) = proposer(Some(&["claude-main/opus"]));
    let before = creates(&fixture).len();

    rows(&mut fixture, &session, &[("api", Some("opus"))]).unwrap();

    assert_eq!(creates(&fixture).len(), before + 1);
    assert!(!models_loading(&fixture, &session));
    assert!(efforts_loading(&fixture, &session, "opus"));
}

#[test]
fn a_row_without_a_model_has_no_efforts_loading_while_its_models_do() {
    let (_dir, mut fixture, session) = proposer(None);
    rows(&mut fixture, &session, &[("api", None)]).unwrap();

    let options = fixture
        .app
        .proposal_options(&session, &backend_id("claude-main"), None)
        .unwrap();

    assert!(options.models_loading);
    assert!(!options.efforts_loading);
}

#[test]
fn the_probes_lists_fill_the_cache() {
    let (_dir, mut fixture, session) = proposer(None);
    rows(&mut fixture, &session, &[("api", None)]).unwrap();
    assert!(models_loading(&fixture, &session));

    created(
        &mut fixture,
        options(&["opus", "sonnet"], "opus", &["low", "high"]),
    );

    let main = backend_id("claude-main");
    assert_eq!(
        ids(fixture.app.cached_models(&Machine::Local, &main)),
        Some(vec!["opus".to_owned(), "sonnet".to_owned()])
    );
    assert_eq!(
        ids(fixture
            .app
            .cached_efforts(&Machine::Local, &main, &ConfigValueId::new("opus"))),
        Some(vec!["low".to_owned(), "high".to_owned()])
    );
    assert!(!models_loading(&fixture, &session));
}

#[test]
fn a_wanted_models_efforts_are_asked_once() {
    let (_dir, mut fixture, session) = proposer(None);
    let wanted = [("api", Some("sonnet")), ("web", Some("haiku"))];
    rows(&mut fixture, &session, &wanted).unwrap();
    let probe = created(
        &mut fixture,
        options(&["opus", "sonnet", "haiku"], "opus", &["low", "high"]),
    );

    rows(&mut fixture, &session, &wanted).unwrap();
    rows(&mut fixture, &session, &wanted).unwrap();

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
        ids(fixture.app.cached_efforts(
            &Machine::Local,
            &backend_id("claude-main"),
            &ConfigValueId::new("sonnet")
        )),
        Some(vec!["medium".to_owned()])
    );
    assert!(!efforts_loading(&fixture, &session, "sonnet"));
    rows(&mut fixture, &session, &wanted).unwrap();
    assert_eq!(
        set_configs(&fixture),
        [
            (probe.clone(), "model".to_owned(), "sonnet".to_owned()),
            (probe, "model".to_owned(), "haiku".to_owned())
        ]
    );
}

#[test]
fn a_refused_model_is_not_asked_again() {
    let (_dir, mut fixture, session) = proposer(None);
    let wanted = [("api", Some("sonnet"))];
    rows(&mut fixture, &session, &wanted).unwrap();
    let probe = created(&mut fixture, options(&["opus"], "opus", &["low"]));
    rows(&mut fixture, &session, &wanted).unwrap();

    update(
        &mut fixture,
        &probe,
        AgentUpdate::ConfigRejected {
            option: ConfigId::new("model"),
            value: ConfigValueId::new("sonnet"),
            error: "no such model".into(),
        },
    );
    rows(&mut fixture, &session, &wanted).unwrap();

    assert!(!efforts_loading(&fixture, &session, "sonnet"));
    assert_eq!(set_configs(&fixture).len(), 1);
}

#[test]
fn a_rejection_of_another_option_leaves_the_question_out() {
    let (_dir, mut fixture, session) = proposer(None);
    let wanted = [("api", Some("sonnet"))];
    rows(&mut fixture, &session, &wanted).unwrap();
    let probe = created(&mut fixture, options(&["opus"], "opus", &["low"]));
    rows(&mut fixture, &session, &wanted).unwrap();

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
    rows(&mut fixture, &session, &wanted).unwrap();
    assert_eq!(set_configs(&fixture).len(), 1);
}

#[test]
fn an_answer_under_another_spelling_settles_the_model() {
    let (_dir, mut fixture, session) = proposer(None);
    let wanted = [("api", Some("opus"))];
    rows(&mut fixture, &session, &wanted).unwrap();
    let probe = created(&mut fixture, options(&["claude-opus"], "sonnet", &["low"]));
    rows(&mut fixture, &session, &wanted).unwrap();

    update(
        &mut fixture,
        &probe,
        AgentUpdate::ConfigOptions(options(&["claude-opus"], "claude-opus", &["high"])),
    );
    rows(&mut fixture, &session, &wanted).unwrap();
    rows(&mut fixture, &session, &wanted).unwrap();

    assert_eq!(set_configs(&fixture).len(), 1);
    assert!(!efforts_loading(&fixture, &session, "opus"));
}

#[test]
fn an_unprompted_answer_sends_no_second_question() {
    let (_dir, mut fixture, session) = proposer(None);
    let wanted = [("api", Some("sonnet"))];
    rows(&mut fixture, &session, &wanted).unwrap();
    let probe = created(&mut fixture, options(&["opus", "sonnet"], "opus", &["low"]));
    rows(&mut fixture, &session, &wanted).unwrap();

    update(
        &mut fixture,
        &probe,
        AgentUpdate::ConfigOptions(options(&["opus", "sonnet"], "opus", &["low"])),
    );
    rows(&mut fixture, &session, &wanted).unwrap();

    assert_eq!(set_configs(&fixture).len(), 1);
}

#[test]
fn an_unwanted_probe_is_closed() {
    let (_dir, mut fixture, session) = proposer(None);
    let wanted = [("api", None)];
    rows(&mut fixture, &session, &wanted).unwrap();
    let (_, first) = probe(&fixture);

    rows(&mut fixture, &session, &[]).unwrap();

    assert_eq!(closed(&fixture.backend), std::slice::from_ref(&first));
    assert!(!models_loading(&fixture, &session));
    let late = fixture.app.apply_event(BackendEvent::SessionClosed {
        session: first.clone(),
        error: SessionFailure::AgentExited,
    });
    assert!(late.is_ok());
    let before = creates(&fixture).len();
    rows(&mut fixture, &session, &wanted).unwrap();
    assert_eq!(creates(&fixture).len(), before + 1);
    assert_ne!(probe(&fixture).1, first);
}

#[test]
fn a_failed_probe_is_not_restarted_while_wanted() {
    let (_dir, mut fixture, session) = proposer(None);
    let wanted = [("api", Some("opus"))];
    rows(&mut fixture, &session, &wanted).unwrap();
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
    rows(&mut fixture, &session, &wanted).unwrap();
    assert_eq!(creates(&fixture).len(), before);

    rows(&mut fixture, &session, &[]).unwrap();
    assert!(closed(&fixture.backend).is_empty());
    rows(&mut fixture, &session, &wanted).unwrap();
    assert_eq!(creates(&fixture).len(), before + 1);
}

#[test]
fn a_closed_probe_fails() {
    let (_dir, mut fixture, session) = proposer(None);
    rows(&mut fixture, &session, &[("api", Some("opus"))]).unwrap();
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
    rows(&mut fixture, &session, &[]).unwrap();
    assert!(closed(&fixture.backend).is_empty());
}

#[test]
fn a_probe_that_cannot_be_queued_fails() {
    let (_dir, mut fixture, session) = proposer(None);
    let wanted = [("api", None)];
    rows(&mut fixture, &session, &[]).unwrap();
    let before = creates(&fixture).len();
    fixture.backend.fail_next_call();

    rows(&mut fixture, &session, &wanted).unwrap();
    rows(&mut fixture, &session, &wanted).unwrap();

    assert_eq!(creates(&fixture).len(), before + 1);
    assert!(!models_loading(&fixture, &session));
}

#[test]
fn a_question_that_cannot_be_queued_fails_the_probe() {
    let (_dir, mut fixture, session) = proposer(None);
    let wanted = [("api", Some("sonnet"))];
    rows(&mut fixture, &session, &wanted).unwrap();
    fixture.backend.fail_next_call();

    let probe = created(&mut fixture, options(&["opus", "sonnet"], "opus", &["low"]));
    rows(&mut fixture, &session, &wanted).unwrap();

    assert_eq!(set_configs(&fixture).len(), 1);
    assert!(!efforts_loading(&fixture, &session, "sonnet"));
    rows(&mut fixture, &session, &[]).unwrap();
    assert_eq!(closed(&fixture.backend), std::slice::from_ref(&probe));
}

#[test]
fn a_probe_without_a_model_option_asks_nothing() {
    let (_dir, mut fixture, session) = proposer(None);
    let wanted = [("api", Some("sonnet"))];
    rows(&mut fixture, &session, &wanted).unwrap();
    let before = creates(&fixture).len();
    let probe = created(&mut fixture, Vec::new());

    assert_eq!(closed(&fixture.backend), std::slice::from_ref(&probe));
    rows(&mut fixture, &session, &wanted).unwrap();

    assert!(set_configs(&fixture).is_empty());
    assert_eq!(creates(&fixture).len(), before);
    assert!(!models_loading(&fixture, &session));
    assert!(!efforts_loading(&fixture, &session, "sonnet"));
    rows(&mut fixture, &session, &[]).unwrap();
    assert_eq!(closed(&fixture.backend), std::slice::from_ref(&probe));
}

#[test]
fn a_ready_probe_starts_again_once_its_lists_expired() {
    let (_dir, mut fixture, session) = proposer(None);
    let wanted = [("api", None)];
    rows(&mut fixture, &session, &wanted).unwrap();
    let first = created(&mut fixture, options(&["opus", "sonnet"], "opus", &["low"]));
    rows(&mut fixture, &session, &wanted).unwrap();
    let before = creates(&fixture).len();

    fixture.clock.advance(CACHE_TTL + 1);
    rows(&mut fixture, &session, &wanted).unwrap();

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
    rows(&mut fixture, &session, &wanted).unwrap();
    assert_eq!(creates(&fixture).len(), before + 1);
}

#[test]
fn an_expired_efforts_list_is_asked_again_by_a_fresh_probe() {
    let (_dir, mut fixture, session) = proposer(None);
    let wanted = [("api", Some("sonnet"))];
    rows(&mut fixture, &session, &wanted).unwrap();
    let first = created(&mut fixture, options(&["opus", "sonnet"], "opus", &["low"]));
    rows(&mut fixture, &session, &wanted).unwrap();
    update(
        &mut fixture,
        &first,
        AgentUpdate::ConfigOptions(options(&["opus", "sonnet"], "sonnet", &["high"])),
    );

    fixture.clock.advance(CACHE_TTL + 1);
    rows(&mut fixture, &session, &wanted).unwrap();
    let second = created(&mut fixture, options(&["opus", "sonnet"], "opus", &["low"]));
    rows(&mut fixture, &session, &wanted).unwrap();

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
    let wanted = [("api", Some("sonnet"))];
    rows(&mut fixture, &session, &wanted).unwrap();
    let probe = created(&mut fixture, options(&["opus"], "opus", &["low"]));
    rows(&mut fixture, &session, &wanted).unwrap();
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

    rows(&mut fixture, &session, &wanted).unwrap();
    fixture.clock.advance(CACHE_TTL);
    rows(&mut fixture, &session, &wanted).unwrap();

    assert_eq!(creates(&fixture).len(), before);
    assert!(closed(&fixture.backend).is_empty());
    fixture.clock.advance(1);
    rows(&mut fixture, &session, &wanted).unwrap();
    assert_eq!(creates(&fixture).len(), before + 1);
    assert_eq!(closed(&fixture.backend), [probe]);
}

#[test]
fn a_probe_waiting_for_an_answer_is_not_started_again() {
    let (_dir, mut fixture, session) = proposer(None);
    let wanted = [("api", Some("sonnet"))];
    rows(&mut fixture, &session, &wanted).unwrap();
    created(&mut fixture, options(&["opus", "sonnet"], "opus", &["low"]));
    rows(&mut fixture, &session, &wanted).unwrap();
    let before = creates(&fixture).len();

    fixture.clock.advance(CACHE_TTL + 1);
    rows(&mut fixture, &session, &wanted).unwrap();

    assert_eq!(creates(&fixture).len(), before);
    assert!(closed(&fixture.backend).is_empty());
}

#[test]
fn an_old_probe_whose_lists_are_fresh_is_kept() {
    let (_dir, mut fixture, session) = proposer(None);
    let wanted = [("api", Some("opus"))];
    rows(&mut fixture, &session, &wanted).unwrap();
    created(&mut fixture, options(&["opus", "sonnet"], "opus", &["low"]));
    rows(&mut fixture, &session, &wanted).unwrap();
    let before = creates(&fixture).len();

    fixture.clock.advance(CACHE_TTL + 1);
    cache(&mut fixture, &["opus", "sonnet"], "opus", &["low"]);
    rows(&mut fixture, &session, &wanted).unwrap();

    assert_eq!(creates(&fixture).len(), before);
    assert!(closed(&fixture.backend).is_empty());
}

#[test]
fn a_want_whose_folder_is_unknown_starts_no_probe() {
    let (_dir, mut fixture, session) = proposer(None);
    let before = creates(&fixture).len();

    rows(&mut fixture, &session, &[("nowhere", None)]).unwrap();
    assert_eq!(creates(&fixture).len(), before);

    rows(&mut fixture, &session, &[("nowhere", None), ("web", None)]).unwrap();
    let (.., cwd, _) = creates(&fixture).pop().unwrap();
    assert!(cwd.as_path().ends_with("web"));
}

#[test]
fn a_probe_stays_out_of_the_sessions() {
    let (_dir, mut fixture, session) = proposer(None);
    fixture.app.set_tool_notes(ToolNotes::default());
    rows(&mut fixture, &session, &[("api", None)]).unwrap();
    let sessions = fixture.app.sessions.all().len();
    let tree = fixture.app.tree();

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

    assert_eq!(fixture.app.sessions.all().len(), sessions);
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

#[test]
fn a_proposal_never_checked_starts_nothing() {
    let (_dir, mut fixture, session) = proposer(None);
    let before = creates(&fixture).len();

    fixture
        .app
        .record_proposal(&session, vec![proposed("api", "Do it", "")])
        .unwrap();
    select(&mut fixture.app, &fixture.store, session);

    assert_eq!(creates(&fixture).len(), before);
}

#[test]
fn a_failed_check_keeps_the_rows() {
    let (_dir, mut fixture, session) = proposer(None);
    rows(&mut fixture, &session, &[("api", None)]).unwrap();
    let project = fixture.app.session(&session).unwrap().project.clone();
    fixture
        .app
        .settings
        .set_project(project, Ok(proposal_settings(Some(&["gone"]), None)));

    let failed = rows(&mut fixture, &session, &[]);

    assert!(
        matches!(failed, Err(AppError::ProjectRules(_))),
        "{failed:?}"
    );
    select(&mut fixture.app, &fixture.store, session);
    assert!(closed(&fixture.backend).is_empty());
}

#[test]
fn approving_a_proposal_no_card_checked_starts_no_probe() {
    let (_dir, mut fixture, session) = proposer(None);
    fixture
        .app
        .record_proposal(&session, vec![proposed("api", "Do it", "")])
        .unwrap();
    let proposal = proposal_id(&fixture.app, &session);
    let before = creates(&fixture).len();

    let approval = fixture
        .app
        .approve_proposal(session, proposal, vec![row("api", None)]);
    answer_files(&mut fixture);

    assert!(matches!(approval, Ok(Approval::Started(_))), "{approval:?}");
    let started = creates(&fixture).split_off(before);
    assert_eq!(started.len(), 1);
    assert!(fixture.app.session(&started[0].1).is_ok());
    assert!(closed(&fixture.backend).is_empty());
}

#[test]
fn an_approval_refused_before_any_check_starts_no_probe() {
    let (_dir, mut fixture, session) = proposer(None);
    let api = fixture.app.session(&session).unwrap().cwd.join("api");
    fixture
        .git
        .add_repository(api.clone(), repo_info(&api, "main", &["main"], &[]));
    fixture
        .app
        .record_proposal(&session, vec![proposed("api", "Do it", "")])
        .unwrap();
    let proposal = proposal_id(&fixture.app, &session);
    let before = creates(&fixture).len();
    let child = ChildChoice {
        branch: BranchChoice {
            mode: BranchMode::Worktree,
            branch: "feat/x".into(),
            ..BranchChoice::default()
        },
        ..row("api", None)
    };

    // The repository has not been read yet, so the approval refuses.
    let approval = fixture.app.approve_proposal(session, proposal, vec![child]);
    assert!(settle(&mut fixture.app, &fixture.git).is_empty());

    assert!(
        matches!(approval, Err(AppError::InvalidChildren(_))),
        "{approval:?}"
    );
    assert_eq!(creates(&fixture).len(), before);
}

#[test]
fn deciding_the_proposal_closes_its_probe() {
    let (_dir, mut fixture, session) = proposer(None);
    rows(&mut fixture, &session, &[("api", None)]).unwrap();
    let (_, probe) = probe(&fixture);
    let proposal = proposal_id(&fixture.app, &session);

    fixture
        .app
        .reject_proposal(session, proposal, None)
        .unwrap();

    assert!(closed(&fixture.backend).contains(&probe));
}

#[test]
fn a_newer_proposal_closes_the_old_rows_probe() {
    let (_dir, mut fixture, session) = proposer(None);
    rows(&mut fixture, &session, &[("api", None)]).unwrap();
    let (_, probe) = probe(&fixture);

    fixture
        .app
        .record_proposal(&session, vec![proposed("web", "Do it", "")])
        .unwrap();

    assert_eq!(closed(&fixture.backend), [probe]);
}

#[test]
fn closing_the_project_closes_its_cards_probe() {
    let (_dir, mut fixture, session) = proposer(None);
    rows(&mut fixture, &session, &[("api", None)]).unwrap();
    let (_, probe) = probe(&fixture);
    let project = fixture.app.session(&session).unwrap().project.clone();

    fixture.app.close_project(project).unwrap();

    assert_eq!(closed(&fixture.backend), [probe]);
}

#[test]
fn deleting_the_proposer_closes_its_probe() {
    let (_dir, mut fixture, session) = proposer(None);
    rows(&mut fixture, &session, &[("api", None)]).unwrap();
    let (_, probe) = probe(&fixture);

    fixture.app.delete(session, &[]).unwrap();

    assert!(closed(&fixture.backend).contains(&probe));
}

#[test]
fn an_approval_in_flight_keeps_its_probe() {
    let (dir, mut fixture, session) = proposer(None);
    let api = dir.path().join("api");
    fixture
        .git
        .add_repository(api.clone(), repo_info(&api, "main", &["main"], &[]));
    let child = ChildChoice {
        branch: BranchChoice {
            mode: BranchMode::Worktree,
            branch: "feat/x".into(),
            ..BranchChoice::default()
        },
        ..row("api", None)
    };
    check(&mut fixture, &session, std::slice::from_ref(&child)).unwrap();
    assert!(settle(&mut fixture.app, &fixture.git).is_empty());
    answer_files(&mut fixture);
    let (_, probe) = probe(&fixture);
    let proposal = proposal_id(&fixture.app, &session);

    let approval = fixture.app.approve_proposal(session, proposal, vec![child]);

    assert_eq!(approval.unwrap(), Approval::Pending);
    assert!(!closed(&fixture.backend).contains(&probe));
}

#[test]
fn a_row_on_an_unconfigured_backend_starts_nothing() {
    let (_dir, mut fixture, session) = proposer(None);
    let before = creates(&fixture).len();
    let gone = ChildChoice {
        backend: backend_id("gone"),
        ..row("api", None)
    };

    check(&mut fixture, &session, &[gone]).unwrap();

    assert_eq!(creates(&fixture).len(), before);
}

#[test]
fn a_probes_answer_asks_at_once() {
    let (_dir, mut fixture, session) = proposer(None);
    rows(&mut fixture, &session, &[("api", Some("sonnet"))]).unwrap();

    let probe = created(&mut fixture, options(&["opus", "sonnet"], "opus", &["low"]));

    assert_eq!(
        set_configs(&fixture),
        [(probe, "model".to_owned(), "sonnet".to_owned())]
    );
}

/// Two proposers whose cards check a row in `api` and one in `web` while the cache knows
/// the lists, shown in the order `shown`; once the lists expire, the folder of the one probe
/// that starts.
fn folder_after_showing(shown: [usize; 2]) -> (TempDir, MachinePath) {
    let (dir, mut fixture, first) = proposer(None);
    let project = fixture.app.session(&first).unwrap().project.clone();
    let second = attached_session(&mut fixture, &project, Scope::Project);
    cache(&mut fixture, &["opus"], "opus", &["low"]);
    rows(&mut fixture, &first, &[("api", None)]).unwrap();
    rows(&mut fixture, &second, &[("web", None)]).unwrap();
    let proposers = [first, second];
    let before = creates(&fixture).len();

    for index in shown {
        select(&mut fixture.app, &fixture.store, proposers[index].clone());
    }
    assert_eq!(creates(&fixture).len(), before);
    fixture.clock.advance(CACHE_TTL + 1);
    let last = proposers[shown[1]].clone();
    select(&mut fixture.app, &fixture.store, last);

    let started = creates(&fixture).split_off(before);
    assert_eq!(started.len(), 1);
    let (.., cwd, _) = started[0].clone();
    (dir, cwd)
}

#[test]
fn the_shown_sessions_rows_pick_the_folder() {
    let (dir, cwd) = folder_after_showing([1, 0]);
    assert_eq!(cwd, at(dir.path().join("api")));

    let (dir, cwd) = folder_after_showing([0, 1]);
    assert_eq!(cwd, at(dir.path().join("web")));
}

#[test]
fn the_shown_sessions_older_proposal_picks_the_folder() {
    let (dir, mut fixture, session) = proposer(None);
    let api = dir.path().join("api");
    fixture
        .git
        .add_repository(api.clone(), repo_info(&api, "main", &["main"], &[]));
    select(&mut fixture.app, &fixture.store, session.clone());
    cache(&mut fixture, &["opus"], "opus", &["low"]);
    let child = ChildChoice {
        branch: BranchChoice {
            mode: BranchMode::Worktree,
            branch: "feat/x".into(),
            ..BranchChoice::default()
        },
        ..row("api", None)
    };
    check(&mut fixture, &session, std::slice::from_ref(&child)).unwrap();
    assert!(settle(&mut fixture.app, &fixture.git).is_empty());
    answer_files(&mut fixture);
    let older = proposal_id(&fixture.app, &session);
    let approval = fixture
        .app
        .approve_proposal(session.clone(), older.clone(), vec![child]);
    assert_eq!(approval.unwrap(), Approval::Pending);
    // The approval in flight keeps the older proposal beside the newer one.
    fixture
        .app
        .record_proposal(&session, vec![proposed("web", "Do it", "")])
        .unwrap();
    let newer = fixture
        .app
        .undecided
        .proposals_of(&session)
        .into_iter()
        .find(|id| *id != older)
        .unwrap();
    fixture
        .app
        .check_split(&session, &newer, &[row("web", None)])
        .unwrap();
    let before = creates(&fixture).len();

    fixture.clock.advance(CACHE_TTL + 1);
    select(&mut fixture.app, &fixture.store, session);

    let started = creates(&fixture).split_off(before);
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].3, at(api));
}

/// A proposer with two undecided proposals, `older` in `api` and `newer` in `web`, whose cards
/// check one row each, and an unrelated session `other`, while the cache knows the lists;
/// `older` has the greater id, so the order of the proposals in the transcript and the order
/// of their ids disagree.
fn proposer_with_two_cards() -> (TempDir, Fixture, SessionId, SessionId) {
    let (dir, mut fixture, session) = proposer(None);
    for repository in ["api", "web"] {
        let folder = dir.path().join(repository);
        fixture
            .git
            .add_repository(folder.clone(), repo_info(&folder, "main", &["main"], &[]));
    }
    let (mut older, mut newer) = (ProposalId::new(), ProposalId::new());
    if older.to_string() < newer.to_string() {
        std::mem::swap(&mut older, &mut newer);
    }
    for (id, repository) in [(&older, "api"), (&newer, "web")] {
        fixture
            .app
            .record(
                &session,
                &TranscriptRecord::ChildrenProposed {
                    id: id.clone(),
                    children: vec![proposed(repository, "Do it", "")],
                },
            )
            .unwrap();
    }
    // The proposals are known to the app once the history is loaded.
    fixture.app.unload(&session);
    select(&mut fixture.app, &fixture.store, session.clone());
    cache(&mut fixture, &["opus"], "opus", &["low"]);
    fixture
        .app
        .check_split(&session, &older, &[row("api", None)])
        .unwrap();
    fixture
        .app
        .check_split(&session, &newer, &[row("web", None)])
        .unwrap();
    let project = fixture.app.session(&session).unwrap().project.clone();
    let other = attached_session(&mut fixture, &project, Scope::Project);
    select(&mut fixture.app, &fixture.store, session.clone());
    (dir, fixture, session, other)
}

/// The folder of the one probe that starts when `other`, an unrelated session of the project,
/// sends an event and the probes are synced.
fn folder_of_the_probe_started_by(fixture: &mut Fixture, other: &SessionId) -> MachinePath {
    fixture.clock.advance(CACHE_TTL + 1);
    let before = creates(fixture).len();
    send(fixture, other, AgentUpdate::Notice("anything".into()));
    let started = creates(fixture).split_off(before);
    assert_eq!(started.len(), 1);
    started[0].3.clone()
}

#[test]
fn the_shown_sessions_proposals_are_ordered_as_its_loaded_transcript_has_them() {
    let (dir, mut fixture, _session, other) = proposer_with_two_cards();

    let folder = folder_of_the_probe_started_by(&mut fixture, &other);

    assert_eq!(folder, at(dir.path().join("api")));
}

#[test]
fn while_the_shown_transcript_loads_its_proposals_are_ordered_by_their_ids() {
    let (dir, mut fixture, session, other) = proposer_with_two_cards();
    fixture.app.unload(&session);
    fixture.app.select_session(session.clone()).unwrap();
    assert!(fixture.app.loading(&session));

    let folder = folder_of_the_probe_started_by(&mut fixture, &other);

    assert_eq!(folder, at(dir.path().join("web")));
    let errors = crate::testing::apply_store(&mut fixture.app, &fixture.store);
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
fn after_a_failed_load_the_shown_sessions_proposals_are_ordered_by_their_ids() {
    let (dir, mut fixture, session, other) = proposer_with_two_cards();
    fixture.app.unload(&session);
    fixture.store.set_corrupt_updates_of(session.clone());
    fixture.app.select_session(session.clone()).unwrap();
    let errors = crate::testing::apply_store(&mut fixture.app, &fixture.store);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(fixture.app.session_view().unwrap().load_failed);

    let folder = folder_of_the_probe_started_by(&mut fixture, &other);

    assert_eq!(folder, at(dir.path().join("web")));
}
