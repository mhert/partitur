#![allow(clippy::unwrap_used)]

use crate::testing::{at, at_host};
use std::collections::BTreeMap;

use super::*;
use crate::app::test_support::proposal_settings;
use crate::notify_event::NotifyEvent;
use crate::settings::{Level, RepositorySettings, SettingsLayer};

fn backend(name: &str) -> BackendInfo {
    BackendInfo {
        id: BackendId::try_from(name).unwrap(),
        name: name.into(),
        command: format!("agent-{name}"),
    }
}

/// A layer whose link opener is `opener`.
fn layer(opener: &str) -> SettingsLayer {
    let mut layer = SettingsLayer::default();
    layer.set(Level::Global, "link_opener", opener).unwrap();
    layer
}

/// Settings with the link opener `open`, the home `/home/me`, the temporary folder `/tmp`, and
/// the one backend `claude`, which is the default.
fn settings() -> Settings {
    Settings::new(
        GlobalSettings {
            layer: layer("open"),
            home: Some(at("/home/me")),
            temp_dirs: vec![at("/tmp")],
        },
        vec![backend("claude")],
        BackendId::try_from("claude").unwrap(),
    )
}

fn applied(update_check: bool) -> AppliedConfig {
    AppliedConfig {
        hosts: Vec::new(),
        global: layer("xdg-open"),
        backends: vec![backend("codex"), backend("gemini")],
        default: BackendId::try_from("gemini").unwrap(),
        update_check,
    }
}

#[test]
fn apply_replaces_layer_backends_and_default_and_keeps_home_and_temp_dirs() {
    let mut settings = settings();
    settings.apply(applied(true));
    assert_eq!(settings.global(), &layer("xdg-open"));
    assert_eq!(settings.home(&Machine::Local), Some(&at("/home/me")));
    assert_eq!(settings.temp_dirs(&Machine::Local), [at("/tmp")]);
    assert_eq!(
        settings.backends(&Machine::Local),
        &[backend("codex"), backend("gemini")]
    );
    assert_eq!(
        settings.local_default(),
        &BackendId::try_from("gemini").unwrap()
    );
}

#[test]
fn apply_returns_the_update_check_of_the_file() {
    assert!(settings().apply(applied(true)));
    assert!(!settings().apply(applied(false)));
}

#[test]
fn a_backend_is_listed_only_when_one_of_the_backends_has_its_id() {
    let backends = [backend("claude"), backend("codex")];

    assert!(lists_backend(
        &backends,
        &BackendId::try_from("codex").unwrap()
    ));
    assert!(!lists_backend(
        &backends,
        &BackendId::try_from("work").unwrap()
    ));
    assert!(!lists_backend(&[], &BackendId::try_from("claude").unwrap()));
}

#[test]
fn has_backend_knows_only_configured_backends() {
    let mut settings = settings();
    assert!(settings.has_backend(&Machine::Local, &BackendId::try_from("claude").unwrap()));
    assert!(!settings.has_backend(&Machine::Local, &BackendId::try_from("codex").unwrap()));
    settings.apply(applied(true));
    assert!(!settings.has_backend(&Machine::Local, &BackendId::try_from("claude").unwrap()));
    assert!(settings.has_backend(&Machine::Local, &BackendId::try_from("codex").unwrap()));
}

#[test]
fn a_project_without_settings_is_none_and_a_bad_file_keeps_its_error() {
    let mut settings = settings();
    let (good, bad, unread) = (ProjectId::new(), ProjectId::new(), ProjectId::new());
    let project = ProjectSettings {
        project: layer("firefox"),
        ..ProjectSettings::default()
    };
    settings.set_project(good.clone(), Ok(project.clone()));
    settings.set_project(bad.clone(), Err("invalid key".into()));
    assert_eq!(settings.project(&good), Some(&Ok(project)));
    assert_eq!(settings.project(&bad), Some(&Err("invalid key".into())));
    assert_eq!(settings.project(&unread), None);
    settings.set_project(bad.clone(), Ok(ProjectSettings::default()));
    assert_eq!(
        settings.project(&bad),
        Some(&Ok(ProjectSettings::default()))
    );
}

#[test]
fn proposal_rules_say_why_they_cannot_be_read() {
    let mut settings = Settings::new(
        GlobalSettings::default(),
        vec![backend("claude"), backend("codex")],
        BackendId::try_from("claude").unwrap(),
    );
    let project = ProjectId::new();
    let other = ProjectId::new();
    assert_eq!(
        settings.proposal_rules(&other, &Machine::Local),
        Err(format!("{other} has no settings read"))
    );
    settings.set_project(project.clone(), Err("broken".into()));
    assert_eq!(
        settings.proposal_rules(&project, &Machine::Local),
        Err("broken".into())
    );
    settings.set_project(
        project.clone(),
        Ok(proposal_settings(Some(&["gemini"]), None)),
    );
    assert!(settings.proposal_rules(&project, &Machine::Local).is_err());
    settings.set_project(
        project.clone(),
        Ok(proposal_settings(Some(&["codex"]), None)),
    );
    let rules = settings.proposal_rules(&project, &Machine::Local).unwrap();
    assert!(rules.allows_backend(&BackendId::try_from("codex").unwrap()));
    assert!(!rules.allows_backend(&BackendId::try_from("claude").unwrap()));
}

/// A layer at `level` that switches on just `events`.
fn notify_layer(level: Level, events: &[NotifyEvent]) -> SettingsLayer {
    let names: Vec<String> = events.iter().map(|event| event.name().to_owned()).collect();
    let mut layer = SettingsLayer::default();
    layer.set_list(level, "notify", &names).unwrap();
    layer
}

/// Just `events`.
fn events(events: &[NotifyEvent]) -> NotifyEvents {
    let names: Vec<String> = events.iter().map(|event| event.name().to_owned()).collect();
    NotifyEvents::parse(&names).unwrap()
}

#[test]
fn the_events_switched_on_come_from_the_repository_then_the_project_then_the_global_layer() {
    let mut settings = Settings::new(
        GlobalSettings {
            layer: notify_layer(Level::Global, &[NotifyEvent::Failed]),
            ..GlobalSettings::default()
        },
        Vec::new(),
        BackendId::try_from("claude").unwrap(),
    );
    let (layered, bare) = (ProjectId::new(), ProjectId::new());
    let (api, web) = (
        RepositoryId::try_from("api").unwrap(),
        RepositoryId::try_from("web").unwrap(),
    );
    let repository = RepositorySettings {
        layer: notify_layer(Level::Repository, &[NotifyEvent::ChildIdle]),
        folders: BTreeMap::new(),
    };
    settings.set_project(
        layered.clone(),
        Ok(ProjectSettings {
            project: notify_layer(Level::Project, &[NotifyEvent::Idle]),
            repositories: BTreeMap::from([(api.clone(), repository)]),
        }),
    );
    settings.set_project(bare.clone(), Ok(ProjectSettings::default()));

    assert_eq!(
        settings.notify_events(&layered, Some(&api)),
        events(&[NotifyEvent::ChildIdle])
    );
    assert_eq!(
        settings.notify_events(&layered, Some(&web)),
        events(&[NotifyEvent::Idle])
    );
    assert_eq!(
        settings.notify_events(&layered, None),
        events(&[NotifyEvent::Idle])
    );
    assert_eq!(
        settings.notify_events(&bare, Some(&api)),
        events(&[NotifyEvent::Failed])
    );
}

#[test]
fn broken_or_unread_project_settings_switch_on_every_event() {
    let mut settings = Settings::new(
        GlobalSettings {
            layer: notify_layer(Level::Global, &[NotifyEvent::Failed]),
            ..GlobalSettings::default()
        },
        Vec::new(),
        BackendId::try_from("claude").unwrap(),
    );
    let (broken, unread) = (ProjectId::new(), ProjectId::new());
    let api = RepositoryId::try_from("api").unwrap();
    settings.set_project(broken.clone(), Err("invalid key".into()));

    for repository in [None, Some(&api)] {
        assert_eq!(
            settings.notify_events(&broken, repository),
            NotifyEvents::default()
        );
        assert_eq!(
            settings.notify_events(&unread, repository),
            NotifyEvents::default()
        );
    }
}

#[test]
fn the_global_link_opener_is_the_layers_else_the_systems_handler() {
    assert_eq!(
        settings().global_link_opener(),
        layer("open").link_opener().cloned().unwrap()
    );

    let unset = Settings::new(
        GlobalSettings::default(),
        vec![backend("claude")],
        BackendId::try_from("claude").unwrap(),
    );
    assert_eq!(unset.global_link_opener(), LinkOpener::default());
}

#[test]
fn broken_project_settings_fall_back_to_the_global_commands() {
    let patterns = |list: &[&str]| {
        let list: Vec<String> = list.iter().map(|p| (*p).to_owned()).collect();
        let mut layer = SettingsLayer::default();
        layer
            .set_list(Level::Project, "allowed_commands", &list)
            .unwrap();
        layer
    };
    let global = patterns(&["g *"]);
    let expected = |list: &[&str]| {
        let list: Vec<String> = list.iter().map(|p| (*p).to_owned()).collect();
        AllowedCommands::parse(&list).unwrap()
    };
    let mut settings = Settings::new(
        GlobalSettings {
            layer: global,
            ..GlobalSettings::default()
        },
        Vec::new(),
        BackendId::try_from("claude").unwrap(),
    );
    let (own, bare, broken, unread) = (
        ProjectId::new(),
        ProjectId::new(),
        ProjectId::new(),
        ProjectId::new(),
    );
    settings.set_project(
        own.clone(),
        Ok(ProjectSettings {
            project: patterns(&["p *"]),
            ..ProjectSettings::default()
        }),
    );
    settings.set_project(bare.clone(), Ok(ProjectSettings::default()));
    settings.set_project(broken.clone(), Err("bad file".into()));

    assert_eq!(settings.allowed_commands(&own), expected(&["p *"]));
    assert_eq!(settings.allowed_commands(&bare), expected(&["g *"]));
    assert_eq!(settings.allowed_commands(&broken), expected(&["g *"]));
    assert_eq!(settings.allowed_commands(&unread), expected(&["g *"]));
}

#[test]
fn the_check_model_is_the_projects_else_the_global_one() {
    let layer = |level, value: &str| {
        let mut layer = SettingsLayer::default();
        layer.set(level, "command_check_model", value).unwrap();
        layer
    };
    let mut settings = Settings::new(
        GlobalSettings {
            layer: layer(Level::Global, "g/m"),
            ..GlobalSettings::default()
        },
        Vec::new(),
        BackendId::try_from("claude").unwrap(),
    );
    let (own, bare, broken, unread) = (
        ProjectId::new(),
        ProjectId::new(),
        ProjectId::new(),
        ProjectId::new(),
    );
    settings.set_project(
        own.clone(),
        Ok(ProjectSettings {
            project: layer(Level::Project, "p/m"),
            ..ProjectSettings::default()
        }),
    );
    settings.set_project(bare.clone(), Ok(ProjectSettings::default()));
    settings.set_project(broken.clone(), Err("bad file".into()));

    let backend = |project| settings.command_check_model(project).map(|m| m.backend);
    assert_eq!(backend(&own), Some("p".into()));
    assert_eq!(backend(&bare), Some("g".into()));
    assert_eq!(backend(&broken), Some("g".into()));
    assert_eq!(backend(&unread), Some("g".into()));
}

/// The machine `host`.
fn the_host() -> Machine {
    Machine::Host(crate::testing::host("host"))
}

/// What `host` offers: the backend `remote`, its home and its temporary folder.
fn host_facts() -> HostFacts {
    HostFacts {
        config_error: None,
        home: Some(at_host("host", "/home/host")),
        temp_dirs: vec![at_host("host", "/scratch")],
        backends: vec![backend("remote")],
        default: BackendId::trusted("remote"),
    }
}

#[test]
fn each_machine_has_its_own_facts() {
    let mut settings = settings();
    settings.host_connected(crate::testing::host("host"), host_facts());

    assert_eq!(settings.backends(&Machine::Local), &[backend("claude")]);
    assert_eq!(settings.backends(&the_host()), &[backend("remote")]);
    assert_eq!(
        settings.default_backend(&Machine::Local),
        Some(settings.local_default())
    );
    assert_eq!(settings.local_default(), &BackendId::trusted("claude"));
    assert_eq!(
        settings.default_backend(&the_host()),
        Some(&BackendId::trusted("remote"))
    );
    assert_eq!(settings.home(&Machine::Local), Some(&at("/home/me")));
    assert_eq!(
        settings.home(&the_host()),
        Some(&at_host("host", "/home/host"))
    );
    assert_eq!(settings.temp_dirs(&Machine::Local), &[at("/tmp")]);
    assert_eq!(
        settings.temp_dirs(&the_host()),
        &[at_host("host", "/scratch")]
    );
    let remote = BackendId::trusted("remote");
    assert!(settings.has_backend(&the_host(), &remote));
    assert!(!settings.has_backend(&Machine::Local, &remote));
}

#[test]
fn a_host_offers_nothing_while_it_is_not_connected() {
    let mut settings = settings();
    let mac = Machine::Host(crate::testing::host("mac"));
    let nothing = |settings: &Settings, machine: &Machine| {
        assert!(settings.backends(machine).is_empty());
        assert_eq!(settings.default_backend(machine), None);
        assert_eq!(settings.home(machine), None);
        assert!(settings.temp_dirs(machine).is_empty());
    };
    nothing(&settings, &the_host());
    assert_eq!(
        settings.connected(&the_host()),
        Err(NotConnected(crate::testing::host("host")))
    );

    settings.host_connected(crate::testing::host("host"), host_facts());
    assert_eq!(settings.connected(&the_host()), Ok(()));
    nothing(&settings, &mac);
    assert_eq!(
        settings.connected(&mac),
        Err(NotConnected(crate::testing::host("mac")))
    );

    settings.host_lost(&crate::testing::host("host"));
    nothing(&settings, &the_host());
    assert_eq!(
        settings.connected(&the_host()),
        Err(NotConnected(crate::testing::host("host")))
    );
    assert_eq!(settings.connected(&Machine::Local), Ok(()));
}

#[test]
fn a_changed_config_file_leaves_the_hosts_backends() {
    let mut settings = settings();
    settings.host_connected(crate::testing::host("host"), host_facts());

    settings.apply(applied(true));

    assert_eq!(
        settings.backends(&Machine::Local),
        &[backend("codex"), backend("gemini")]
    );
    assert_eq!(settings.local_default(), &BackendId::trusted("gemini"));
    assert_eq!(settings.facts(&the_host()), Ok(&host_facts()));
}

#[test]
fn the_rules_of_a_project_are_read_with_its_machines_backends() {
    let mut settings = settings();
    settings.host_connected(crate::testing::host("host"), host_facts());
    let project = ProjectId::new();
    settings.set_project(
        project.clone(),
        Ok(proposal_settings(Some(&["remote"]), None)),
    );

    let rules = settings.proposal_rules(&project, &the_host()).unwrap();
    assert!(rules.allows_backend(&BackendId::trusted("remote")));
    assert!(settings.proposal_rules(&project, &Machine::Local).is_err());
    assert!(settings.project_allows(&project, &the_host(), &backend("remote")));
    assert!(!settings.project_allows(&project, &Machine::Local, &backend("remote")));
}
