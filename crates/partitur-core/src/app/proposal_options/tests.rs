#![allow(clippy::unwrap_used)]

use crate::testing::at;
use std::collections::HashMap;

use super::*;
use crate::app::ids::Ids;
use crate::app::probes::{ModelDemand, Wanted};
use crate::app::test_support::{backend_id, proposal_settings, stored_session};
use crate::backend::{ConfigCategory, ConfigOption};
use crate::ids::{BackendInfo, ConfigId, ProjectId, RepositoryId};
use crate::project::Project;
use crate::proposal_settings::{CACHE_TTL, Picked};
use crate::review::ReviewMode;
use crate::session::{BranchChoice, Fold};
use crate::settings::{GlobalSettings, ProjectSettings};

/// The time the query checks the cached lists against.
const NOW: u64 = 10 * CACHE_TTL;

/// The components a [`ProposalQuery`] reads, built with their own methods: the backends
/// `claude`, the default, and `codex`, one project and its settings.
struct World {
    sessions: Sessions,
    settings: Settings,
    probes: Probes,
    project: Project,
}

impl World {
    /// A world whose project restricts nothing.
    fn new() -> Self {
        let backends = ["claude", "codex"]
            .into_iter()
            .map(|name| BackendInfo {
                id: backend_id(name),
                name: name.into(),
                command: format!("agent-{name}"),
            })
            .collect();
        let mut settings = Settings::new(GlobalSettings::default(), backends, backend_id("claude"));
        let project = Project {
            id: ProjectId::new(),
            root: at("/work/shop"),
            name: "shop".into(),
            repositories: Vec::new(),
            instruction_files: Vec::new(),
            closed: false,
            fold: Fold::Open,
        };
        settings.set_project(project.id.clone(), Ok(ProjectSettings::default()));
        let mut sessions = Sessions::default();
        sessions.add_project(project.clone());
        Self {
            sessions,
            settings,
            probes: Probes::new(),
            project,
        }
    }

    /// The query over this world at [`NOW`].
    fn query(&self) -> ProposalQuery<'_> {
        ProposalQuery::new(&self.sessions, &self.settings, &self.probes, NOW)
    }

    /// Lets the project's settings allow the `backends` and `models` given.
    fn rules(&mut self, backends: Option<&[&str]>, models: Option<&[&str]>) {
        self.settings.set_project(
            self.project.id.clone(),
            Ok(proposal_settings(backends, models)),
        );
    }

    /// Keeps `settings` as the project's.
    fn project_settings(&mut self, settings: Result<ProjectSettings, String>) {
        self.settings.set_project(self.project.id.clone(), settings);
    }

    /// Adds a session on `backend` running `model` at `effort`; returns its id.
    fn add(&mut self, backend: &str, model: Option<&str>, effort: Option<&str>) -> SessionId {
        let mut session = stored_session(&self.project, "proposer", 1);
        session.backend = backend_id(backend);
        session.model = model.map(ConfigValueId::new);
        session.effort = effort.map(ConfigValueId::new);
        session.review = ReviewMode::AtEnd;
        let id = session.id.clone();
        self.sessions.add(session);
        id
    }

    /// The proposer: on `claude`, running `opus` at `high`.
    fn proposer(&mut self) -> SessionId {
        self.add("claude", Some("opus"), Some("high"))
    }

    /// The session `id` as stored.
    fn session(&self, id: &SessionId) -> Session {
        self.sessions.get(id).unwrap().clone()
    }

    /// Lets an agent of `backend` running `current` report `models`, and `efforts` for
    /// `current`, at `at`.
    fn report(&mut self, backend: &str, current: &str, models: &[&str], efforts: &[&str], at: u64) {
        let choices = |ids: &[&str]| {
            ids.iter()
                .map(|id| ConfigChoice {
                    id: ConfigValueId::new(*id),
                    name: id.to_uppercase(),
                })
                .collect()
        };
        let options = [
            ConfigOption {
                id: ConfigId::new("model"),
                name: "Model".into(),
                category: ConfigCategory::Model,
                current: ConfigValueId::new(current),
                choices: choices(models),
            },
            ConfigOption {
                id: ConfigId::new("effort"),
                name: "Effort".into(),
                category: ConfigCategory::Effort,
                current: ConfigValueId::new("low"),
                choices: choices(efforts),
            },
        ];
        self.probes
            .remember(&Machine::Local, &backend_id(backend), &options, at);
    }

    /// Starts a probe of `backend`, which then finds its models and every model's efforts.
    fn finding(&mut self, backend: &str) {
        let wanted = Wanted {
            demand: ModelDemand {
                backend: backend_id(backend),
                project: self.project.id.clone(),
                repository: RepositoryId::try_from("repo").unwrap(),
                model: None,
            },
            machine: Machine::Local,
            folder: Some(at("/repo")),
        };
        assert!(!self.probes.sync(&[wanted], &mut Ids::new(), NOW).is_empty());
    }
}

/// Suggests the `backend`, `model` and `effort` given.
fn wish(backend: Option<&str>, model: Option<&str>, effort: Option<&str>) -> Suggested {
    Suggested {
        backend: backend.map(Into::into),
        model: model.map(Into::into),
        effort: effort.map(Into::into),
        ..Suggested::default()
    }
}

fn value(id: &str) -> ConfigValueId {
    ConfigValueId::new(id)
}

fn ids(choices: Option<&[ConfigChoice]>) -> Option<Vec<&str>> {
    choices.map(|choices| choices.iter().map(|choice| choice.id.as_str()).collect())
}

/// A row on `backend` running `model` at `effort` that was suggested `suggested`, nothing
/// picked.
fn row(
    backend: &str,
    model: Option<&str>,
    effort: Option<&str>,
    suggested: Suggested,
) -> ChildChoice {
    ChildChoice {
        repository: RepositoryId::try_from("repo").unwrap(),
        prompt: String::new(),
        title: String::new(),
        auto_allow: false,
        review: ReviewMode::None,
        branch: BranchChoice::default(),
        backend: backend_id(backend),
        model: model.map(ConfigValueId::new),
        effort: effort.map(ConfigValueId::new),
        suggested,
        picked: Picked::default(),
    }
}

fn unknown(result: Result<impl std::fmt::Debug, AppError>, id: &SessionId) {
    assert!(matches!(result, Err(AppError::UnknownSession(found)) if found == *id));
}

// row_backend

#[test]
fn a_row_starts_on_the_suggested_backend_when_it_is_configured_and_allowed() {
    let mut world = World::new();
    let proposer = world.proposer();
    let backend = world
        .query()
        .row_backend(&proposer, &wish(Some("codex"), None, None));
    assert_eq!(backend.unwrap(), backend_id("codex"));
}

#[test]
fn a_row_suggesting_an_unconfigured_backend_starts_on_the_proposers() {
    let mut world = World::new();
    let proposer = world.add("codex", None, None);
    let backend = world
        .query()
        .row_backend(&proposer, &wish(Some("gemini"), None, None));
    assert_eq!(backend.unwrap(), backend_id("codex"));
}

#[test]
fn a_row_suggesting_a_backend_the_project_does_not_allow_starts_on_the_proposers() {
    let mut world = World::new();
    world.rules(Some(&["claude"]), None);
    let proposer = world.proposer();
    let backend = world
        .query()
        .row_backend(&proposer, &wish(Some("codex"), None, None));
    assert_eq!(backend.unwrap(), backend_id("claude"));
}

#[test]
fn row_backend_of_an_unknown_session_fails() {
    let world = World::new();
    let gone = SessionId::new();
    unknown(
        world.query().row_backend(&gone, &Suggested::default()),
        &gone,
    );
}

// default_row_backend

#[test]
fn the_default_row_backend_is_the_proposers_own_when_allowed() {
    let mut world = World::new();
    let proposer = world.add("codex", None, None);
    let query = world.query();
    let rules = query.rules_of(&proposer).unwrap();
    assert_eq!(
        query.default_row_backend(&proposer, &rules).unwrap(),
        backend_id("codex")
    );
}

#[test]
fn the_default_row_backend_is_the_default_when_the_proposers_is_not_configured() {
    let mut world = World::new();
    let proposer = world.add("gemini", None, None);
    let query = world.query();
    let rules = query.rules_of(&proposer).unwrap();
    assert_eq!(
        query.default_row_backend(&proposer, &rules).unwrap(),
        backend_id("claude")
    );
}

#[test]
fn the_default_row_backend_is_the_first_allowed_when_the_rules_do_not_allow_the_proposers() {
    let mut world = World::new();
    world.rules(Some(&["codex"]), None);
    let proposer = world.proposer();
    let query = world.query();
    let rules = query.rules_of(&proposer).unwrap();
    assert_eq!(
        query.default_row_backend(&proposer, &rules).unwrap(),
        backend_id("codex")
    );
}

#[test]
fn the_default_row_backend_stays_the_proposers_when_the_rules_allow_none() {
    let mut world = World::new();
    world.rules(Some(&[]), None);
    let proposer = world.proposer();
    let query = world.query();
    let rules = query.rules_of(&proposer).unwrap();
    assert_eq!(
        query.default_row_backend(&proposer, &rules).unwrap(),
        backend_id("claude")
    );
}

#[test]
fn default_row_backend_of_an_unknown_session_fails() {
    let world = World::new();
    let gone = SessionId::new();
    unknown(
        world
            .query()
            .default_row_backend(&gone, &ProposalRules::default()),
        &gone,
    );
}

// row_model

#[test]
fn a_row_runs_the_suggested_model_when_the_backend_offers_it() {
    let mut world = World::new();
    world.report("claude", "opus", &["opus", "sonnet"], &[], NOW);
    let proposer = world.proposer();
    let own = world.session(&proposer);
    let model = world.query().row_model(
        &proposer,
        &backend_id("claude"),
        &wish(None, Some("SONNET"), None),
        Some(&own),
    );
    assert_eq!(model.unwrap(), Some(value("sonnet")));
}

#[test]
fn a_row_on_the_proposers_backend_runs_its_model_when_nothing_restricts_models() {
    let mut world = World::new();
    let proposer = world.proposer();
    let own = world.session(&proposer);
    let model = world.query().row_model(
        &proposer,
        &backend_id("claude"),
        &wish(None, Some("haiku"), None),
        Some(&own),
    );
    assert_eq!(model.unwrap(), Some(value("opus")));
}

#[test]
fn a_row_on_the_proposers_backend_runs_its_model_when_the_project_allows_it() {
    let mut world = World::new();
    world.rules(None, Some(&["claude/sonnet", "claude/opus"]));
    let proposer = world.proposer();
    let own = world.session(&proposer);
    let model = world.query().row_model(
        &proposer,
        &backend_id("claude"),
        &Suggested::default(),
        Some(&own),
    );
    assert_eq!(model.unwrap(), Some(value("opus")));
}

#[test]
fn a_row_runs_the_first_allowed_model_when_the_proposers_is_not_allowed() {
    let mut world = World::new();
    world.rules(None, Some(&["claude/sonnet", "claude/haiku"]));
    let proposer = world.proposer();
    let own = world.session(&proposer);
    let model = world.query().row_model(
        &proposer,
        &backend_id("claude"),
        &Suggested::default(),
        Some(&own),
    );
    assert_eq!(model.unwrap(), Some(value("sonnet")));
}

#[test]
fn a_row_without_a_proposer_runs_the_first_allowed_model_or_the_agents_default() {
    let mut world = World::new();
    world.rules(None, Some(&["codex/gpt"]));
    let proposer = world.proposer();
    let query = world.query();
    let none = Suggested::default();
    assert_eq!(
        query
            .row_model(&proposer, &backend_id("codex"), &none, None)
            .unwrap(),
        Some(value("gpt"))
    );
    assert_eq!(
        query
            .row_model(&proposer, &backend_id("claude"), &none, None)
            .unwrap(),
        None
    );
}

#[test]
fn a_row_on_another_backend_does_not_take_the_proposers_model() {
    let mut world = World::new();
    let proposer = world.proposer();
    let own = world.session(&proposer);
    let model = world.query().row_model(
        &proposer,
        &backend_id("codex"),
        &Suggested::default(),
        Some(&own),
    );
    assert_eq!(model.unwrap(), None);
}

#[test]
fn row_model_of_an_unknown_session_fails() {
    let world = World::new();
    let gone = SessionId::new();
    unknown(
        world
            .query()
            .row_model(&gone, &backend_id("claude"), &Suggested::default(), None),
        &gone,
    );
}

// row_effort

#[test]
fn a_row_on_the_agents_default_model_runs_the_default_effort() {
    let mut world = World::new();
    let proposer = world.proposer();
    let own = world.session(&proposer);
    let effort = world.query().row_effort(
        &proposer,
        &backend_id("claude"),
        None,
        &wish(None, None, Some("high")),
        Some(&own),
    );
    assert_eq!(effort, None);
}

#[test]
fn a_row_runs_the_suggested_effort_when_the_model_offers_it() {
    let mut world = World::new();
    world.report("claude", "opus", &["opus"], &["low", "max"], NOW);
    let proposer = world.proposer();
    let own = world.session(&proposer);
    let effort = world.query().row_effort(
        &proposer,
        &backend_id("claude"),
        Some(&value("opus")),
        &wish(None, None, Some("max")),
        Some(&own),
    );
    assert_eq!(effort, Some(value("max")));
}

#[test]
fn a_row_on_a_model_reported_without_efforts_runs_the_default_effort() {
    let mut world = World::new();
    world.report("claude", "opus", &["opus"], &[], NOW);
    let proposer = world.proposer();
    let own = world.session(&proposer);
    let effort = world.query().row_effort(
        &proposer,
        &backend_id("claude"),
        Some(&value("opus")),
        &Suggested::default(),
        Some(&own),
    );
    assert_eq!(effort, None);
}

#[test]
fn a_row_on_the_proposers_backend_and_model_runs_its_effort() {
    let mut world = World::new();
    let proposer = world.proposer();
    let own = world.session(&proposer);
    let effort = world.query().row_effort(
        &proposer,
        &backend_id("claude"),
        Some(&value("opus")),
        &wish(None, None, Some("max")),
        Some(&own),
    );
    assert_eq!(effort, Some(value("high")));
}

#[test]
fn a_row_on_another_model_or_without_a_proposer_runs_the_default_effort() {
    let mut world = World::new();
    let proposer = world.proposer();
    let own = world.session(&proposer);
    let query = world.query();
    let none = Suggested::default();
    let claude = backend_id("claude");
    assert_eq!(
        query.row_effort(
            &proposer,
            &claude,
            Some(&value("sonnet")),
            &none,
            Some(&own)
        ),
        None
    );
    assert_eq!(
        query.row_effort(
            &proposer,
            &backend_id("codex"),
            Some(&value("opus")),
            &none,
            Some(&own)
        ),
        None
    );
    assert_eq!(
        query.row_effort(&proposer, &claude, Some(&value("opus")), &none, None),
        None
    );
}

// settings_backend

fn running(backend: &str, model: Option<&str>, effort: Option<&str>) -> ChildSettings {
    ChildSettings {
        backend: backend_id(backend),
        model: model.map(ConfigValueId::new),
        effort: effort.map(ConfigValueId::new),
        review: ReviewMode::EachUnit,
    }
}

#[test]
fn a_settings_row_starts_on_the_suggested_backend_when_allowed() {
    let mut world = World::new();
    let child = world.proposer();
    let current = running("claude", None, None);
    let backend =
        world
            .query()
            .settings_backend(&child, &current, &wish(Some("codex"), None, None));
    assert_eq!(backend.unwrap(), backend_id("codex"));
}

#[test]
fn a_settings_row_starts_on_the_current_backend_without_a_usable_suggestion() {
    let mut world = World::new();
    world.rules(Some(&["claude"]), None);
    let child = world.add("codex", None, None);
    let current = running("claude", None, None);
    let query = world.query();
    for suggested in [
        Suggested::default(),
        wish(Some("gemini"), None, None),
        wish(Some("codex"), None, None),
    ] {
        assert_eq!(
            query
                .settings_backend(&child, &current, &suggested)
                .unwrap(),
            backend_id("claude")
        );
    }
}

#[test]
fn settings_backend_of_an_unknown_session_fails() {
    let world = World::new();
    let gone = SessionId::new();
    let current = running("claude", None, None);
    unknown(
        world
            .query()
            .settings_backend(&gone, &current, &Suggested::default()),
        &gone,
    );
}

// settings_row

#[test]
fn a_settings_row_takes_the_suggested_effort_when_the_model_offers_it() {
    let mut world = World::new();
    world.report("claude", "opus", &["opus"], &["low", "max"], NOW);
    let child = world.proposer();
    let current = running("claude", Some("opus"), Some("low"));
    let row = world.query().settings_row(
        &child,
        &current,
        &backend_id("claude"),
        &wish(None, None, Some("max")),
    );
    assert_eq!(row.unwrap(), (Some(value("opus")), Some(value("max"))));
}

#[test]
fn a_settings_row_keeps_the_current_effort_while_the_efforts_are_not_known() {
    let mut world = World::new();
    let child = world.add("codex", None, None);
    let current = running("claude", Some("opus"), Some("low"));
    let row = world.query().settings_row(
        &child,
        &current,
        &backend_id("claude"),
        &wish(None, None, Some("max")),
    );
    assert_eq!(row.unwrap(), (Some(value("opus")), Some(value("low"))));
}

#[test]
fn a_settings_row_drops_the_current_effort_the_model_does_not_offer() {
    let mut world = World::new();
    world.report("claude", "opus", &["opus"], &["max"], NOW);
    let child = world.proposer();
    let current = running("claude", Some("opus"), Some("low"));
    let row = world.query().settings_row(
        &child,
        &current,
        &backend_id("claude"),
        &Suggested::default(),
    );
    assert_eq!(row.unwrap(), (Some(value("opus")), None));
}

#[test]
fn a_settings_row_on_another_backend_drops_the_current_effort() {
    let mut world = World::new();
    let child = world.proposer();
    let current = running("claude", Some("opus"), Some("low"));
    let row = world.query().settings_row(
        &child,
        &current,
        &backend_id("codex"),
        &Suggested::default(),
    );
    assert_eq!(row.unwrap(), (None, None));
}

#[test]
fn a_settings_row_keeps_the_childs_effort_on_the_agents_default_model_and_on_a_restricted_first_model()
 {
    let mut world = World::new();
    world.rules(None, Some(&["codex/gpt"]));
    let child = world.proposer();
    let query = world.query();
    let none = Suggested::default();
    let claude = backend_id("claude");
    let on_default = running("claude", None, Some("low"));
    assert_eq!(
        query
            .settings_row(&child, &on_default, &claude, &none)
            .unwrap(),
        (None, Some(value("low")))
    );
    let mut restricted = World::new();
    restricted.rules(None, Some(&["claude/sonnet"]));
    let child = restricted.proposer();
    let on_opus = running("claude", Some("opus"), Some("low"));
    assert_eq!(
        restricted
            .query()
            .settings_row(&child, &on_opus, &claude, &none)
            .unwrap(),
        (Some(value("sonnet")), Some(value("low")))
    );
}

#[test]
fn settings_row_of_an_unknown_session_fails() {
    let world = World::new();
    let gone = SessionId::new();
    let current = running("claude", None, None);
    unknown(
        world.query().settings_row(
            &gone,
            &current,
            &backend_id("claude"),
            &Suggested::default(),
        ),
        &gone,
    );
}

// proposal_options

#[test]
fn without_a_cache_the_options_offer_no_models_and_do_not_load() {
    let mut world = World::new();
    let proposer = world.proposer();
    let options = world
        .query()
        .proposal_options(&proposer, &backend_id("claude"), Some(&value("opus")))
        .unwrap();
    assert_eq!(
        options
            .backends
            .iter()
            .map(|info| info.id.as_str())
            .collect::<Vec<_>>(),
        ["claude", "codex"]
    );
    assert_eq!(options.models, None);
    assert!(options.agent_default);
    assert_eq!(options.efforts, None);
    assert!(!options.models_loading);
    assert!(!options.efforts_loading);
}

#[test]
fn a_fresh_cache_names_the_models_and_efforts() {
    let mut world = World::new();
    world.report(
        "claude",
        "opus",
        &["opus", "sonnet"],
        &["low"],
        NOW - CACHE_TTL,
    );
    let proposer = world.proposer();
    let options = world
        .query()
        .proposal_options(&proposer, &backend_id("claude"), Some(&value("opus")))
        .unwrap();
    assert_eq!(ids(options.models.as_deref()), Some(vec!["opus", "sonnet"]));
    assert!(options.agent_default);
    assert_eq!(ids(options.efforts.as_deref()), Some(vec!["low"]));
}

#[test]
fn a_cache_older_than_a_day_is_not_there() {
    let mut world = World::new();
    world.report("claude", "opus", &["opus"], &["low"], NOW - CACHE_TTL - 1);
    let proposer = world.proposer();
    let options = world
        .query()
        .proposal_options(&proposer, &backend_id("claude"), Some(&value("opus")))
        .unwrap();
    assert_eq!(options.models, None);
    assert_eq!(options.efforts, None);
}

#[test]
fn the_options_load_while_a_probe_finds_what_is_not_cached() {
    let mut world = World::new();
    world.finding("claude");
    let proposer = world.proposer();
    let query = world.query();
    let claude = backend_id("claude");
    let options = query
        .proposal_options(&proposer, &claude, Some(&value("opus")))
        .unwrap();
    assert!(options.models_loading);
    assert!(options.efforts_loading);
    let options = query.proposal_options(&proposer, &claude, None).unwrap();
    assert!(options.models_loading);
    assert!(!options.efforts_loading);
    let options = query
        .proposal_options(&proposer, &backend_id("codex"), Some(&value("gpt")))
        .unwrap();
    assert!(!options.models_loading);
    assert!(!options.efforts_loading);
}

#[test]
fn cached_lists_do_not_load_while_a_probe_runs() {
    let mut world = World::new();
    world.finding("claude");
    world.report("claude", "opus", &["opus"], &["low"], NOW);
    let proposer = world.proposer();
    let options = world
        .query()
        .proposal_options(&proposer, &backend_id("claude"), Some(&value("opus")))
        .unwrap();
    assert!(!options.models_loading);
    assert!(!options.efforts_loading);
}

#[test]
fn restricted_models_are_named_as_reported_else_as_the_proposers_else_as_allowed() {
    let mut world = World::new();
    world.rules(
        Some(&["codex", "claude"]),
        Some(&["claude/SONNET", "claude/OPUS", "claude/haiku"]),
    );
    world.report("claude", "sonnet", &["sonnet"], &[], NOW);
    let proposer = world.proposer();
    let options = world
        .query()
        .proposal_options(&proposer, &backend_id("claude"), None)
        .unwrap();
    assert_eq!(
        options
            .backends
            .iter()
            .map(|info| info.id.as_str())
            .collect::<Vec<_>>(),
        ["codex", "claude"]
    );
    let models = options.models.unwrap();
    assert_eq!(
        models
            .iter()
            .map(|choice| (choice.id.as_str(), choice.name.as_str()))
            .collect::<Vec<_>>(),
        [("sonnet", "SONNET"), ("opus", "OPUS"), ("haiku", "haiku")]
    );
    assert!(!options.agent_default);
}

#[test]
fn proposal_options_of_an_unknown_session_fail() {
    let world = World::new();
    let gone = SessionId::new();
    unknown(
        world
            .query()
            .proposal_options(&gone, &backend_id("claude"), None),
        &gone,
    );
}

// proposal_start

#[test]
fn a_row_starts_from_the_suggestions_else_the_proposers_settings() {
    let mut world = World::new();
    world.report("codex", "gpt", &["gpt", "mini"], &["low", "max"], NOW);
    let proposer = world.proposer();
    let query = world.query();
    let child = |suggested| ProposedChild {
        repository: RepositoryId::try_from("repo").unwrap(),
        prompt: String::new(),
        title: String::new(),
        title_source: crate::session::TitleSource::Given,
        base: None,
        suggested,
    };
    assert_eq!(
        query
            .proposal_start(&proposer, &child(Suggested::default()))
            .unwrap(),
        StartSettings {
            backend: backend_id("claude"),
            model: Some(value("opus")),
            effort: Some(value("high")),
            review: ReviewMode::AtEnd,
        }
    );
    let mut asked = wish(Some("codex"), Some("gpt"), Some("max"));
    asked.review = Some(ReviewMode::EachUnit);
    assert_eq!(
        query.proposal_start(&proposer, &child(asked)).unwrap(),
        StartSettings {
            backend: backend_id("codex"),
            model: Some(value("gpt")),
            effort: Some(value("max")),
            review: ReviewMode::EachUnit,
        }
    );
    let gone = SessionId::new();
    unknown(
        query.proposal_start(&gone, &child(Suggested::default())),
        &gone,
    );
}

// asked_notes

#[test]
fn a_suggested_backend_the_row_does_not_run_is_noted_unless_picked() {
    let mut world = World::new();
    let proposer = world.proposer();
    let query = world.query();
    let mut asked = row("claude", None, None, wish(Some("codex"), None, None));
    assert_eq!(
        query.asked_notes(&proposer, &asked),
        ["asked for backend \"codex\""]
    );
    asked.picked.backend = true;
    assert!(query.asked_notes(&proposer, &asked).is_empty());
    let same = row("codex", None, None, wish(Some("CODEX"), None, None));
    assert!(query.asked_notes(&proposer, &same).is_empty());
}

#[test]
fn a_suggested_model_or_effort_the_row_does_not_have_is_noted_unless_picked() {
    let mut world = World::new();
    world.report("claude", "opus", &["opus", "sonnet"], &["low", "max"], NOW);
    let proposer = world.proposer();
    let query = world.query();
    let mut asked = row(
        "claude",
        Some("opus"),
        Some("low"),
        wish(Some("gemini"), Some("sonnet"), Some("max")),
    );
    assert_eq!(
        query.asked_notes(&proposer, &asked),
        [
            "asked for backend \"gemini\"",
            "asked for model \"sonnet\"",
            "asked for effort \"max\"",
        ]
    );
    asked.picked = Picked {
        backend: true,
        model: true,
        effort: true,
    };
    assert!(query.asked_notes(&proposer, &asked).is_empty());
    let kept = row(
        "claude",
        Some("opus"),
        Some("max"),
        wish(None, Some("OPUS"), Some("max")),
    );
    assert!(query.asked_notes(&proposer, &kept).is_empty());
    let unknown_lists = row("codex", None, None, wish(None, Some("gpt"), Some("max")));
    assert_eq!(
        query.asked_notes(&proposer, &unknown_lists),
        ["asked for model \"gpt\"", "asked for effort \"max\""]
    );
}

#[test]
fn an_unknown_session_has_no_notes() {
    let world = World::new();
    let asked = row("claude", None, None, wish(Some("codex"), Some("x"), None));
    assert!(
        world
            .query()
            .asked_notes(&SessionId::new(), &asked)
            .is_empty()
    );
}

// inherited

#[test]
fn a_row_inherits_what_equals_the_proposers_in_order() {
    let mut world = World::new();
    let proposer = world.proposer();
    let on_default = world.add("claude", None, None);
    let query = world.query();
    let none = Suggested::default;
    let inherited = |backend, model, effort| Inherited {
        backend,
        model,
        effort,
    };
    let cases = [
        (
            &proposer,
            row("claude", Some("opus"), Some("high"), none()),
            inherited(true, true, true),
        ),
        (
            &proposer,
            row("claude", Some("opus"), Some("low"), none()),
            inherited(true, true, false),
        ),
        (
            &proposer,
            row("claude", Some("sonnet"), Some("high"), none()),
            inherited(true, false, false),
        ),
        (
            &proposer,
            row("codex", Some("opus"), Some("high"), none()),
            inherited(false, false, false),
        ),
        (
            &on_default,
            row("claude", None, None, none()),
            inherited(true, true, true),
        ),
    ];
    for (session, child, expected) in cases {
        assert_eq!(query.inherited(session, &child), expected);
    }
}

#[test]
fn an_unknown_session_inherits_nothing() {
    let world = World::new();
    let child = row("claude", None, None, Suggested::default());
    assert_eq!(
        world.query().inherited(&SessionId::new(), &child),
        Inherited::default()
    );
}

// rules_of and proposal_rules

#[test]
fn rules_that_cannot_be_read_count_as_no_rules() {
    let unreadable = [
        Some(Err("broken".into())),
        Some(Ok(proposal_settings(Some(&["gemini"]), None))),
        None,
    ];
    for settings in unreadable {
        let mut world = World::new();
        match settings {
            Some(settings) => world.project_settings(settings),
            None => world.settings = World::new().settings,
        }
        let proposer = world.proposer();
        assert_eq!(
            world.query().rules_of(&proposer).unwrap(),
            ProposalRules::default()
        );
    }
}

#[test]
fn rules_of_an_unknown_session_fail() {
    let world = World::new();
    let gone = SessionId::new();
    unknown(world.query().rules_of(&gone), &gone);
}

// tool_notes

#[test]
fn each_session_and_the_warm_one_get_the_note_of_their_projects_rules() {
    let mut world = World::new();
    world.rules(Some(&["claude"]), Some(&["claude/sonnet"]));
    let first = world.proposer();
    let second = world.add("codex", None, None);
    let mut broken = world.project.clone();
    broken.id = ProjectId::new();
    world.sessions.add_project(broken.clone());
    world
        .settings
        .set_project(broken.id.clone(), Err("broken".into()));
    let unreadable = stored_session(&broken, "broken", 1);
    let unreadable_id = unreadable.id.clone();
    world.sessions.add(unreadable);
    let warm = SessionId::new();

    let notes = tool_notes(
        &world.sessions,
        &world.settings,
        Some((&warm, &world.project.id)),
    );

    let note = "Backends you may suggest: claude. Models you may suggest on claude: sonnet.";
    let expected: HashMap<SessionId, String> = [first, second, warm]
        .into_iter()
        .map(|session| (session, note.to_owned()))
        .collect();
    assert_eq!(notes, expected);
    assert!(!notes.contains_key(&unreadable_id));
}

#[test]
fn without_a_warm_session_only_the_sessions_get_notes() {
    let mut world = World::new();
    let proposer = world.proposer();

    let notes = tool_notes(&world.sessions, &world.settings, None);

    assert_eq!(
        notes,
        HashMap::from([(
            proposer,
            "Backends you may suggest: claude, codex.".to_owned()
        )])
    );
}

// refused_children

#[test]
fn the_first_refused_child_names_the_refusal() {
    let mut world = World::new();
    world.rules(None, Some(&["claude/sonnet"]));
    let proposer = world.proposer();
    let children = [
        proposed(wish(None, Some("sonnet"), None)),
        proposed(wish(None, Some("opus"), None)),
        proposed(wish(None, Some("haiku"), None)),
    ];

    let refusal = world.query().refused_children(&proposer, &children);

    assert_eq!(
        refusal.unwrap(),
        Some("model \"opus\" is not allowed for claude in this project; allowed: sonnet".into())
    );
}

#[test]
fn a_childs_model_is_checked_against_the_backend_its_row_starts_on() {
    let mut world = World::new();
    world.rules(Some(&["codex"]), Some(&["codex/fast"]));
    let proposer = world.proposer();

    let fits = world
        .query()
        .refused_children(&proposer, &[proposed(wish(None, Some("fast"), None))]);
    let refused = world
        .query()
        .refused_children(&proposer, &[proposed(wish(None, Some("opus"), None))]);

    assert_eq!(fits.unwrap(), None);
    assert_eq!(
        refused.unwrap(),
        Some("model \"opus\" is not allowed for codex in this project; allowed: fast".into())
    );
}

#[test]
fn children_of_a_project_whose_rules_cannot_be_read_are_not_refused() {
    let mut world = World::new();
    world.project_settings(Err("broken".into()));
    let proposer = world.proposer();

    let refusal = world
        .query()
        .refused_children(&proposer, &[proposed(wish(Some("gemini"), None, None))]);

    assert_eq!(refusal.unwrap(), None);
}

#[test]
fn refused_children_of_an_unknown_session_fail() {
    let world = World::new();
    let gone = SessionId::new();
    unknown(world.query().refused_children(&gone, &[]), &gone);
}

/// A child proposed in `repo` that suggests `suggested`.
fn proposed(suggested: Suggested) -> ProposedChild {
    ProposedChild {
        repository: RepositoryId::try_from("repo").unwrap(),
        prompt: "Add it".into(),
        title: "Add it".into(),
        title_source: crate::session::TitleSource::Given,
        base: None,
        suggested,
    }
}

// refused_settings

/// A settings proposal for `child` that suggests `suggested`.
fn settings_for(
    child: &SessionId,
    suggested: Suggested,
) -> crate::child_settings::ProposedSettings {
    crate::child_settings::ProposedSettings {
        child: child.clone(),
        suggested,
    }
}

#[test]
fn the_first_refused_settings_name_the_refusal() {
    let mut world = World::new();
    world.rules(None, Some(&["claude/sonnet"]));
    let (first, second, third) = (
        world.add("claude", None, None),
        world.add("claude", None, None),
        world.add("claude", None, None),
    );
    let children = [
        settings_for(&first, wish(None, Some("sonnet"), None)),
        settings_for(&second, wish(None, Some("opus"), None)),
        settings_for(&third, wish(None, Some("haiku"), None)),
    ];

    let refusal = world.query().refused_settings(&world.project.id, &children);

    assert_eq!(
        refusal.unwrap(),
        Some("model \"opus\" is not allowed for claude in this project; allowed: sonnet".into())
    );
}

#[test]
fn settings_are_checked_against_the_backend_the_child_runs_once_its_pending_change_applies() {
    let mut world = World::new();
    world.rules(None, Some(&["codex/fast"]));
    let child = world.add("claude", None, None);
    world.sessions.update(&child, |pending| {
        pending.pending_settings = Some(crate::child_settings::ChildSettings {
            backend: backend_id("codex"),
            model: None,
            effort: None,
            review: ReviewMode::None,
        });
    });

    let fits = world.query().refused_settings(
        &world.project.id,
        &[settings_for(&child, wish(None, Some("fast"), None))],
    );

    assert_eq!(fits.unwrap(), None);
}

#[test]
fn an_unknown_child_fails_unless_an_earlier_one_was_refused() {
    let mut world = World::new();
    world.rules(None, Some(&["claude/sonnet"]));
    let known = world.add("claude", None, None);
    let gone = SessionId::new();
    let refused = settings_for(&known, wish(None, Some("opus"), None));
    let unknown_child = settings_for(&gone, wish(None, None, None));

    let first_refused = world
        .query()
        .refused_settings(&world.project.id, &[refused.clone(), unknown_child.clone()]);
    let first_unknown = world
        .query()
        .refused_settings(&world.project.id, &[unknown_child, refused]);

    assert!(first_refused.unwrap().is_some());
    unknown(first_unknown, &gone);
}
