//! The application composed without a window: every port [`partitur::compose`] hands the app
//! is answered by its adapter, on throwaway configuration and data folders.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use futures::channel::mpsc::{TryRecvError, UnboundedReceiver};
use partitur::{Composed, KnownHostsFile, Setup, compose};
use partitur_core::{ConfigEvent, MachinePath, ProjectId, ProjectSettingsEvent, StoreEvent};
use partitur_process::ProcessEnv;
use partitur_store::StatePaths;
use tempfile::TempDir;

/// How long an adapter may take to answer.
const LIMIT: Duration = Duration::from_secs(20);

/// The next event on `events`, waited for; the test fails when none arrives in time, as when
/// no adapter holds the other end.
fn next<T>(events: &mut UnboundedReceiver<T>, what: &str) -> T {
    let deadline = Instant::now() + LIMIT;
    loop {
        match events.try_recv() {
            Ok(event) => return event,
            Err(TryRecvError::Closed) => panic!("{what}: the port is gone"),
            Err(TryRecvError::Empty) => {
                assert!(Instant::now() < deadline, "{what}: no answer");
                thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

/// The application composed on a `config.toml` holding `config`, or on none for an empty
/// text, and a fresh data folder; and the folders, which must outlive it.
fn composed(config: &str) -> (Composed, TempDir, TempDir) {
    let config_dir = tempfile::tempdir().unwrap();
    let data_dir = tempfile::tempdir().unwrap();
    let config_file = config_dir.path().join("config.toml");
    if !config.is_empty() {
        fs::write(&config_file, config).unwrap();
    }
    let composed = compose(Setup {
        config_file,
        data_dir: data_dir.path().to_path_buf(),
        process_env: ProcessEnv::ready(Vec::new()),
        exe: None,
        known: Arc::new(KnownHostsFile::under(data_dir.path())),
    })
    .unwrap();
    (composed, config_dir, data_dir)
}

/// Opens `folder` as a project and waits for the files port to scan it and read its settings.
fn open(composed: &mut Composed, folder: &Path) -> ProjectId {
    composed.app.open_project(&MachinePath::local(folder));
    loop {
        let event = next(&mut composed.files_events, "the files port");
        if let Some(project) = composed.app.apply_files_event(event).unwrap() {
            return project;
        }
    }
}

#[test]
fn the_app_runs_the_backends_the_config_file_names() {
    let (composed, _config, _data) = composed(
        "default = \"work\"\n[backends.work]\ncommand = \"/bin/sh\"\n[backends.other]\ncommand = \"/bin/sh\"\n",
    );

    let names: Vec<String> = composed
        .app
        .backends()
        .iter()
        .map(|backend| backend.name.clone())
        .collect();
    assert_eq!(names, ["other", "work"]);
    assert!(composed.update_check);
}

#[test]
fn a_config_file_that_cannot_be_used_is_kept_as_the_apps_error() {
    let (mut composed, _config, _data) = composed(
        "update_check = false\nnotify = [\"x\"]\n[backends.work]\ncommand = \"/bin/sh\"\n",
    );

    // The start goes on with the built-in configuration: its one backend, its update check on.
    assert!(composed.update_check);
    let names: Vec<&str> = composed
        .app
        .backends()
        .iter()
        .map(|backend| backend.name.as_str())
        .collect();
    assert_eq!(names, ["claude"]);
    let error = composed.app.take_config_error().unwrap();
    assert!(error.contains("notify"), "{error}");
}

#[test]
fn the_files_port_opens_a_project_and_the_store_keeps_it() {
    let (mut composed, _config, data) = composed("");
    let project = tempfile::tempdir().unwrap();
    let projects_file = StatePaths::under(data.path()).projects_file();
    assert!(!projects_file.exists());

    let id = open(&mut composed, project.path());

    assert!(
        composed
            .app
            .tree()
            .projects
            .iter()
            .any(|shown| shown.id == id)
    );
    // Dropping the app carries out every write still queued.
    let Composed {
        app,
        mut store_events,
        ..
    } = composed;
    drop(app);
    let saved = fs::read_to_string(&projects_file).unwrap();
    assert!(saved.contains(&id.to_string()), "{saved}");
    // No write failed on the way.
    while let Ok(event) = store_events.try_recv() {
        assert!(
            !matches!(event, StoreEvent::Failed { .. }),
            "a write failed: {event:?}"
        );
    }
}

#[test]
fn the_config_port_answers_the_settings_dialog() {
    let (mut composed, _config, _data) = composed("[backends.work]\ncommand = \"/bin/sh\"\n");

    composed.app.open_settings();

    let event = next(&mut composed.config_events, "the config port");
    assert!(matches!(event, ConfigEvent::Read { .. }), "{event:?}");
    composed.app.apply_config_event(event);
}

#[test]
fn the_project_settings_port_answers_the_settings_dialog_for_an_open_project() {
    let (mut composed, _config, _data) = composed("");
    let project = tempfile::tempdir().unwrap();

    let id = open(&mut composed, project.path());
    // The settings dialog reads the file of every open project as it opens.
    composed.app.open_settings();

    let event = next(
        &mut composed.project_settings_events,
        "the project settings port",
    );
    let ProjectSettingsEvent::Read { project: read, .. } = &event else {
        panic!("not a read: {event:?}");
    };
    assert_eq!(read, &id);
}
