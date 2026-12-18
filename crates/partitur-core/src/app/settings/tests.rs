#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::PathBuf;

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
            home: Some(PathBuf::from("/home/me")),
            temp_dirs: vec![PathBuf::from("/tmp")],
        },
        vec![backend("claude")],
        BackendId::try_from("claude").unwrap(),
    )
}

fn applied(update_check: bool) -> AppliedConfig {
    AppliedConfig {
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
    assert_eq!(
        settings.global(),
        &GlobalSettings {
            layer: layer("xdg-open"),
            home: Some(PathBuf::from("/home/me")),
            temp_dirs: vec![PathBuf::from("/tmp")],
        }
    );
    assert_eq!(settings.backends(), &[backend("codex"), backend("gemini")]);
    assert_eq!(
        settings.default_backend(),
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
    assert!(settings.has_backend(&BackendId::try_from("claude").unwrap()));
    assert!(!settings.has_backend(&BackendId::try_from("codex").unwrap()));
    settings.apply(applied(true));
    assert!(!settings.has_backend(&BackendId::try_from("claude").unwrap()));
    assert!(settings.has_backend(&BackendId::try_from("codex").unwrap()));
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
        settings.proposal_rules(&other),
        Err(format!("{other} has no settings read"))
    );
    settings.set_project(project.clone(), Err("broken".into()));
    assert_eq!(settings.proposal_rules(&project), Err("broken".into()));
    settings.set_project(
        project.clone(),
        Ok(proposal_settings(Some(&["gemini"]), None)),
    );
    assert!(settings.proposal_rules(&project).is_err());
    settings.set_project(
        project.clone(),
        Ok(proposal_settings(Some(&["codex"]), None)),
    );
    let rules = settings.proposal_rules(&project).unwrap();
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
