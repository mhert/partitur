#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use super::*;
use crate::backend::{ConfigChoice, SessionFailure};
use crate::ids::{BackendSessionId, ProjectId, RequestId};
use crate::testing::{at, at_host};

/// This computer.
const LOCAL: Machine = Machine::Local;

/// The backend called `name`.
fn backend(name: &str) -> BackendId {
    BackendId::try_from(name).unwrap()
}

/// A demand of `backend` for its models, and the efforts of `model` where given, from a probe
/// in `folder`, where it can be resolved.
fn wanted(backend_name: &str, model: Option<&str>, folder: Option<&str>) -> Wanted {
    Wanted {
        demand: ModelDemand {
            backend: backend(backend_name),
            project: ProjectId::new(),
            repository: RepositoryId::try_from("repo").unwrap(),
            model: model.map(ConfigValueId::new),
        },
        machine: LOCAL,
        folder: folder.map(at),
    }
}

/// The options of an agent running `model` among `models`, with one effort.
fn options(models: &[&str], model: &str) -> Vec<ConfigOption> {
    let choices = |ids: &[&str]| {
        ids.iter()
            .map(|id| ConfigChoice {
                id: ConfigValueId::new(*id),
                name: (*id).into(),
            })
            .collect()
    };
    vec![
        ConfigOption {
            id: ConfigId::new("model"),
            name: "Model".into(),
            category: ConfigCategory::Model,
            current: ConfigValueId::new(model),
            choices: choices(models),
        },
        ConfigOption {
            id: ConfigId::new("effort"),
            name: "Effort".into(),
            category: ConfigCategory::Effort,
            current: ConfigValueId::new("low"),
            choices: choices(&["low"]),
        },
    ]
}

/// The answer to the create of `session`, offering `config`.
fn created(session: &SessionId, config: Vec<ConfigOption>) -> BackendEvent {
    BackendEvent::SessionCreated {
        request: RequestId(1),
        session: session.clone(),
        backend_session: BackendSessionId::new("probe"),
        config,
    }
}

/// The session of the one `Start` among `effects`.
fn started(effects: &[ProbeEffect]) -> SessionId {
    match effects {
        [ProbeEffect::Start { session, .. }] => session.clone(),
        other => panic!("expected one start, got {other:?}"),
    }
}

/// Probes with the probe of `b`, wanting `models`, started in `/repo` at 0 and answered with a
/// model option at 0; its session.
fn ready(probes: &mut Probes, ids: &mut Ids, models: &[Option<&str>]) -> SessionId {
    let want: Vec<Wanted> = models
        .iter()
        .map(|model| wanted("b", *model, Some("/repo")))
        .collect();
    let session = started(&probes.sync(&want, ids, 0));
    assert_eq!(
        probes
            .event(created(&session, options(&["m0", "m1", "m2"], "m0")), 0)
            .unwrap(),
        []
    );
    session
}

#[test]
fn a_wanted_backend_gets_one_probe() {
    let mut probes = Probes::new();
    let mut ids = Ids::new();
    let want = [wanted("b", None, Some("/repo"))];

    let effects = probes.sync(&want, &mut ids, 0);

    let session = started(&effects);
    assert_eq!(
        effects,
        [ProbeEffect::Start {
            request: RequestId(1),
            session,
            backend: backend("b"),
            folder: at("/repo"),
        }]
    );
    assert!(probes.finds_models(&LOCAL, &backend("b")));
    assert!(probes.sync(&want, &mut ids, 0).is_empty());
}

#[test]
fn a_probe_without_a_folder_is_not_started_and_is_tried_again() {
    let mut probes = Probes::new();
    let mut ids = Ids::new();
    assert!(
        probes
            .sync(&[wanted("b", None, None)], &mut ids, 0)
            .is_empty()
    );
    assert!(!probes.finds_models(&LOCAL, &backend("b")));
    assert_eq!(
        probes
            .sync(&[wanted("b", None, Some("/repo"))], &mut ids, 0)
            .len(),
        1
    );
}

#[test]
fn a_probe_without_a_folder_draws_no_id() {
    let mut probes = Probes::new();
    let mut ids = Ids::new();
    probes.sync(&[wanted("b", None, None)], &mut ids, 0);

    assert_eq!(ids.request(), RequestId(1));
}

#[test]
fn a_refused_start_fails_the_probe_closed() {
    let mut probes = Probes::new();
    let mut ids = Ids::new();
    let want = [wanted("b", Some("m1"), Some("/repo"))];
    let effects = probes.sync(&want, &mut ids, 0);
    let session = started(&effects);

    probes.refused(&effects[0]);

    assert!(!probes.finds_models(&LOCAL, &backend("b")));
    assert!(!probes.finds_efforts(&LOCAL, &backend("b"), &ConfigValueId::new("m1")));
    assert!(probes.sync(&want, &mut ids, 0).is_empty());
    assert_eq!(
        probes.sync(&[], &mut ids, 0),
        [ProbeEffect::Dropped { session }]
    );
}

#[test]
fn a_ready_probe_asks_for_one_wanted_model_at_a_time() {
    let mut probes = Probes::new();
    let mut ids = Ids::new();
    let session = ready(&mut probes, &mut ids, &[Some("m1"), Some("m2")]);
    let want = [
        wanted("b", Some("m1"), Some("/repo")),
        wanted("b", Some("m2"), Some("/repo")),
    ];
    let ask = |model: &str| ProbeEffect::SetModel {
        session: session.clone(),
        option: ConfigId::new("model"),
        model: ConfigValueId::new(model),
    };

    assert_eq!(probes.sync(&want, &mut ids, 0), [ask("m1")]);
    assert!(probes.finds_efforts(&LOCAL, &backend("b"), &ConfigValueId::new("m1")));
    assert!(probes.sync(&want, &mut ids, 0).is_empty());

    let answer = BackendEvent::Update {
        session: session.clone(),
        update: AgentUpdate::ConfigOptions(options(&["m0", "m1", "m2"], "m1")),
    };
    assert_eq!(probes.event(answer, 0).unwrap(), []);
    assert!(!probes.finds_efforts(&LOCAL, &backend("b"), &ConfigValueId::new("m1")));
    assert_eq!(probes.sync(&want, &mut ids, 0), [ask("m2")]);
}

#[test]
fn a_refused_model_does_not_count_as_asked_and_leaves_the_probe_open() {
    let mut probes = Probes::new();
    let mut ids = Ids::new();
    let session = ready(&mut probes, &mut ids, &[Some("m1")]);
    let effects = probes.sync(&[wanted("b", Some("m1"), Some("/repo"))], &mut ids, 0);
    assert_eq!(effects.len(), 1);

    probes.refused(&effects[0]);

    assert!(!probes.finds_efforts(&LOCAL, &backend("b"), &ConfigValueId::new("m1")));
    assert!(!probes.finds_models(&LOCAL, &backend("b")));
    assert_eq!(
        probes.sync(&[], &mut ids, 0),
        [
            ProbeEffect::Close {
                session: session.clone()
            },
            ProbeEffect::Dropped { session }
        ]
    );
}

#[test]
fn an_unwanted_probe_is_closed_then_dropped() {
    let mut probes = Probes::new();
    let mut ids = Ids::new();
    let session = ready(&mut probes, &mut ids, &[None]);

    assert_eq!(
        probes.sync(&[], &mut ids, 0),
        [
            ProbeEffect::Close {
                session: session.clone()
            },
            ProbeEffect::Dropped {
                session: session.clone()
            }
        ]
    );
    assert!(!probes.is_probe(&session));
}

#[test]
fn a_created_session_without_a_model_option_is_closed() {
    let mut probes = Probes::new();
    let mut ids = Ids::new();
    let session = started(&probes.sync(&[wanted("b", None, Some("/repo"))], &mut ids, 0));

    assert_eq!(
        probes.event(created(&session, Vec::new()), 0).unwrap(),
        [ProbeEffect::Close {
            session: session.clone()
        }]
    );
    assert!(!probes.finds_models(&LOCAL, &backend("b")));
    assert_eq!(
        probes.sync(&[], &mut ids, 0),
        [ProbeEffect::Dropped { session }]
    );
}

#[test]
fn a_stale_probe_is_replaced() {
    let mut probes = Probes::new();
    let mut ids = Ids::new();
    let old = ready(&mut probes, &mut ids, &[None]);

    let effects = probes.sync(&[wanted("b", None, Some("/repo"))], &mut ids, CACHE_TTL + 1);

    let [
        ProbeEffect::Close { session: closed },
        ProbeEffect::Dropped { session: dropped },
        ProbeEffect::Start {
            request,
            session: fresh,
            backend: on,
            folder,
        },
    ] = effects.as_slice()
    else {
        panic!("expected close, drop and start, got {effects:?}");
    };
    assert_eq!((closed, dropped), (&old, &old));
    assert_ne!(*fresh, old);
    assert_eq!(*request, RequestId(2));
    assert_eq!(*on, backend("b"));
    assert_eq!(*folder, at("/repo"));
}

#[test]
fn a_stale_probe_whose_lists_are_cached_is_kept() {
    let mut probes = Probes::new();
    let mut ids = Ids::new();
    ready(&mut probes, &mut ids, &[None]);
    probes.remember(
        &LOCAL,
        &backend("b"),
        &options(&["m0"], "m0"),
        CACHE_TTL + 1,
    );

    assert!(
        probes
            .sync(&[wanted("b", None, Some("/repo"))], &mut ids, CACHE_TTL + 1)
            .is_empty()
    );
}

#[test]
fn the_cache_keeps_what_it_was_told_for_a_day() {
    let mut probes = Probes::new();
    let b = backend("b");
    probes.remember(&LOCAL, &b, &options(&["m0", "m1"], "m0"), 10);

    assert_eq!(
        probes
            .cached_models(&LOCAL, &b, 10 + CACHE_TTL)
            .map(<[_]>::len),
        Some(2)
    );
    assert_eq!(
        probes
            .cached_efforts(&LOCAL, &b, &ConfigValueId::new("m0"), 10 + CACHE_TTL)
            .map(<[_]>::len),
        Some(1)
    );
    assert!(probes.cached_models(&LOCAL, &b, 11 + CACHE_TTL).is_none());
}

#[test]
fn a_probes_session_names_its_backend() {
    let mut probes = Probes::new();
    let mut ids = Ids::new();
    let session = started(&probes.sync(&[wanted("b", None, Some("/repo"))], &mut ids, 0));

    assert!(probes.is_probe(&session));
    assert_eq!(probes.backend_of(&session), Some(&(LOCAL, backend("b"))));
    assert_eq!(probes.backend_of(&SessionId::new()), None);
}

#[test]
fn an_event_for_no_probe_is_an_unknown_session() {
    let mut probes = Probes::new();
    let id = SessionId::new();

    let outcome = probes.event(
        BackendEvent::SessionClosed {
            session: id.clone(),
            error: SessionFailure::AgentExited,
        },
        0,
    );

    assert!(matches!(outcome, Err(AppError::UnknownSession(session)) if session == id));
}

#[test]
fn a_created_or_loaded_session_and_an_options_update_report_their_options() {
    let session = SessionId::new();
    let offered = options(&["m0", "m1"], "m0");
    let loaded = BackendEvent::SessionLoaded {
        request: RequestId(2),
        session: session.clone(),
        config: offered.clone(),
    };
    let update = BackendEvent::Update {
        session: session.clone(),
        update: AgentUpdate::ConfigOptions(offered.clone()),
    };

    assert_eq!(
        reported_options(&created(&session, offered.clone())),
        Some(&offered[..])
    );
    assert_eq!(reported_options(&loaded), Some(&offered[..]));
    assert_eq!(reported_options(&update), Some(&offered[..]));
}

#[test]
fn another_event_reports_no_options() {
    let session = SessionId::new();
    let text = BackendEvent::Update {
        session: session.clone(),
        update: AgentUpdate::AgentText("hi".into()),
    };
    let closed = BackendEvent::SessionClosed {
        session,
        error: SessionFailure::AgentExited,
    };

    assert_eq!(reported_options(&text), None);
    assert_eq!(reported_options(&closed), None);
}

#[test]
fn the_options_a_probe_reports_go_to_its_backend_without_further_lookups() {
    let (probe, other) = (backend("probe"), backend("other"));
    let asked = std::cell::Cell::new(false);

    let found = reporting_backend(
        || Some(&probe),
        || {
            asked.set(true);
            Some(&other)
        },
        || {
            asked.set(true);
            Some(&other)
        },
    );

    assert_eq!(found, Some(&probe));
    assert!(!asked.get());
}

#[test]
fn the_options_the_warm_session_reports_go_to_its_backend_without_the_record() {
    let (draft, other) = (backend("draft"), backend("other"));
    let asked = std::cell::Cell::new(false);

    let found = reporting_backend(
        || None,
        || Some(&draft),
        || {
            asked.set(true);
            Some(&other)
        },
    );

    assert_eq!(found, Some(&draft));
    assert!(!asked.get());
}

#[test]
fn the_options_a_session_reports_go_to_the_backend_its_record_holds() {
    let recorded = backend("recorded");

    assert_eq!(
        reporting_backend(|| None, || None, || Some(&recorded)),
        Some(&recorded)
    );
}

#[test]
fn the_options_of_a_session_nothing_knows_go_nowhere() {
    assert_eq!(
        reporting_backend::<&BackendId>(|| None, || None, || None),
        None
    );
}

/// The machine `host`.
fn the_host() -> Machine {
    Machine::Host(crate::testing::host("host"))
}

/// [`wanted`] on `host`.
fn wanted_on_host(backend_name: &str) -> Wanted {
    Wanted {
        machine: the_host(),
        folder: Some(at_host("host", "/repo")),
        ..wanted(backend_name, None, None)
    }
}

#[test]
fn a_backend_of_the_same_name_gets_a_probe_on_each_machine() {
    let mut probes = Probes::new();
    let mut ids = Ids::new();
    let want = [wanted("b", None, Some("/repo")), wanted_on_host("b")];

    let effects = probes.sync(&want, &mut ids, 0);

    let [
        ProbeEffect::Start {
            session: here,
            folder: here_in,
            ..
        },
        ProbeEffect::Start {
            session: there,
            folder: there_in,
            ..
        },
    ] = effects.as_slice()
    else {
        panic!("two starts: {effects:?}");
    };
    assert_eq!(*here_in, at("/repo"));
    assert_eq!(*there_in, at_host("host", "/repo"));
    assert_eq!(probes.backend_of(here), Some(&(LOCAL, backend("b"))));
    assert_eq!(probes.backend_of(there), Some(&(the_host(), backend("b"))));

    // No longer wanted on this computer alone: the other one stays.
    let effects = probes.sync(&[wanted_on_host("b")], &mut ids, 0);
    assert_eq!(
        effects,
        [
            ProbeEffect::Close {
                session: here.clone()
            },
            ProbeEffect::Dropped {
                session: here.clone()
            }
        ]
    );
    assert!(probes.finds_models(&the_host(), &backend("b")));
}

#[test]
fn a_lost_host_drops_its_probes_and_closes_none() {
    let mut probes = Probes::new();
    let mut ids = Ids::new();
    let want = [wanted("b", None, Some("/repo")), wanted_on_host("b")];
    let effects = probes.sync(&want, &mut ids, 0);
    let ProbeEffect::Start { session, .. } = &effects[1] else {
        panic!("a start: {effects:?}");
    };

    assert_eq!(
        probes.host_lost(&crate::testing::host("host")),
        [ProbeEffect::Dropped {
            session: session.clone()
        }]
    );

    assert!(!probes.is_probe(session));
    assert!(probes.finds_models(&LOCAL, &backend("b")));
    assert_eq!(probes.host_lost(&crate::testing::host("host")), []);
}
