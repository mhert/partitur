//! Composing the application: every adapter started on its port, the app loaded on them, and
//! the streams their answers arrive on.
//!
//! [`compose`] is the one place the pieces are wired together. The program calls it before it
//! opens the window, the `orchestrate` example calls it to run an orchestration without one,
//! and the wiring test calls it to see that each port is answered. What only a window needs
//! (the widget engine, the desktop notifier, the update check) is added by the caller.
//!
//! A `config.toml` that cannot be read or holds an invalid setting never stops the
//! composition: the app runs on the built-in configuration and keeps the error, which the
//! settings dialog shows.

use std::error::Error;
use std::path::{Path, PathBuf};

use crate::clock::SystemClock;
use anyhow::Context;
use directories::BaseDirs;
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use partitur_backend_acp::AcpBackend;
use partitur_config::{
    Config, ConfigError, ConfigSetup, DiskConfigFile, Launch, bundled_adapter, global_settings,
    launcher, listing, resolution, update_check,
};
use partitur_core::{
    App, BackendEvent, ConfigEvent, FilesEvent, GitEvent, GlobalSettings, MachinePath,
    ProjectSettingsEvent, Search, SearchEvent, SettingsLayer, StoreEvent, ToolCall,
};
use partitur_git::GitCli;
use partitur_mcp::{HtmlOffer, ToolServer};
use partitur_process::ProcessEnv;
use partitur_store::{
    DiskFiles, DiskProjectSettingsFile, DiskSearch, FileStore, FileWriter, StatePaths,
};

/// What the application is composed on.
#[derive(Debug)]
pub struct Setup {
    /// The path of `config.toml`; a file that does not exist is the built-in configuration.
    pub config_file: PathBuf,
    /// The data folder: projects, sessions, transcripts and the agents' instructions.
    pub data_dir: PathBuf,
    /// The environment of every child process, which may still be read from the login shell;
    /// the backends resolve once it is known, off the caller's thread.
    pub process_env: ProcessEnv,
    /// The running executable, which a release's adapter bundle is found beside and which is
    /// the adapters' launcher on Windows; `None` when it is not known.
    pub exe: Option<PathBuf>,
}

/// The composed application: the app on its ports, and the stream of each port's answers.
///
/// The app owns the store's writer and the backend, which owns the tool server. Dropping the
/// app carries out every write still queued and then shuts the backend down.
pub struct Composed {
    /// The application, loaded from the data folder.
    pub app: App,
    /// What the agents report, and the tools the tool server answered itself.
    pub backend_events: UnboundedReceiver<BackendEvent>,
    /// What git answers.
    pub git_events: UnboundedReceiver<GitEvent>,
    /// What the store's writer reports.
    pub store_events: UnboundedReceiver<StoreEvent>,
    /// What the files port answers.
    pub files_events: UnboundedReceiver<FilesEvent>,
    /// The calls of Partitur's own tools by the sessions that wait for the app's answer.
    pub tool_calls: UnboundedReceiver<ToolCall>,
    /// The search of the sessions' conversations, which the window asks.
    pub search: Box<dyn Search>,
    /// What the search answers.
    pub search_events: UnboundedReceiver<SearchEvent>,
    /// What the port of `config.toml` answers.
    pub config_events: UnboundedReceiver<ConfigEvent>,
    /// What the port of the projects' `settings.toml` answers.
    pub project_settings_events: UnboundedReceiver<ProjectSettingsEvent>,
    /// Switches the `show_html` tool on once a widget engine runs.
    pub html_offer: HtmlOffer,
    /// Whether the configuration lets Partitur check for a newer release.
    pub update_check: bool,
}

/// Starts every adapter on `setup` and loads the app on them.
///
/// # Errors
///
/// Fails when the store's writer, the tool server or the adapter runtime cannot start, or
/// when the app cannot be loaded from the data folder.
pub fn compose(setup: Setup) -> anyhow::Result<Composed> {
    let Setup {
        config_file,
        data_dir,
        process_env,
        exe,
    } = setup;
    let (config, layer, config_error) = load_config(&config_file);
    let update_check = update_check(&config);
    let global = GlobalSettings {
        layer,
        home: BaseDirs::new().map(|dirs| MachinePath::local(dirs.home_dir())),
        temp_dirs: both_spellings(std::env::temp_dir()),
    };
    let paths = StatePaths::under(&data_dir);
    // Every write after the start goes through this one thread, in order, so the window
    // never waits on the disk. The app owns the writer, and drops it before the backend.
    let (writer, store_events) =
        FileWriter::start(FileStore::new(paths.clone())).context("failed to start the store")?;
    // One channel for what the agents report and for the tools the tool server answers itself,
    // so a report arrives before the end of the turn it was made in.
    let (events, backend_events) = unbounded();
    let (calls, tool_calls) = unbounded();
    let tool_server = ToolServer::start(events.clone(), calls)?;
    let endpoints = tool_server.endpoints();
    let html_offer = tool_server.html_offer();
    let tool_notes = tool_server.tool_notes();
    // The backends resolve on the runtime's thread once the process environment is known,
    // on every platform, so a missing command fails only the sessions opened on its backend
    // and never the start.
    let launch = Launch {
        // On Windows every adapter runs under this binary's `--job-run` launcher.
        launcher: launcher(cfg!(windows), exe.clone()),
        // Written by the runtime, off this thread, once the backends are known.
        instructions: Some(paths.instructions_dir()),
    };
    // A release ships the adapter beside the executable, which wins over `PATH` and `npx`.
    let bundle = exe
        .as_deref()
        .and_then(|exe| bundled_adapter(exe, cfg!(windows), cfg!(target_os = "macos")));
    let (infos, default) = listing(&config)?;
    let pending = process_env.clone();
    let resolve = {
        let (bundle, launch) = (bundle.clone(), launch.clone());
        move || resolution(&config, &pending.wait(), bundle.as_ref(), &launch)
    };
    let backend = AcpBackend::start_deferred(resolve, endpoints, tool_server, events)?;
    let reconfigurer = backend.reconfigurer();
    let (git, git_events) = GitCli::start();
    // Every later read of the file system, such as the scan of a folder opened as a project,
    // runs on a thread of its own.
    let (files, files_events) = DiskFiles::start(FileStore::new(paths.clone()));
    // The search panel's searches of the sessions' conversations run on a worker thread too.
    let (search, search_events) = DiskSearch::start(paths.clone());
    // The writer builds the search files of older sessions only once the start's own reads
    // of the store are done, so they do not wait behind it.
    let backfill = writer.backfill_trigger();
    let mut app = App::load(
        Box::new(backend),
        Box::new(writer.store()),
        Box::new(writer),
        Box::new(git.with_process_env(process_env.clone())),
        Box::new(files),
        infos,
        default,
        global,
        Box::new(SystemClock),
    )?;
    // The tool server reads the note of each session's proposal tools, which the app writes.
    app.set_tool_notes(tool_notes);
    let config_events = config_port(
        &mut app,
        ConfigSetup {
            path: config_file,
            env: process_env,
            bundle,
            launch,
            reconfigurer: Some(reconfigurer),
        },
        config_error.as_ref(),
    );
    let project_settings_events = project_settings_port(&mut app, paths);
    backfill.start();
    Ok(Composed {
        app,
        backend_events,
        git_events,
        store_events,
        files_events,
        tool_calls,
        search: Box::new(search),
        search_events,
        config_events,
        project_settings_events,
        html_offer,
        update_check,
    })
}

/// The configuration `path` holds and the global settings layer it sets, or, when either
/// cannot be used, the built-in configuration, which sets no global setting, and the error.
/// The start goes on with the built-in one, and the settings dialog shows the error.
fn load_config(path: &Path) -> (Config, SettingsLayer, Option<ConfigError>) {
    let loaded = Config::load(path).and_then(|config| {
        let layer = global_settings(&config, path)?;
        Ok((config, layer))
    });
    match loaded {
        Ok((config, layer)) => (config, layer, None),
        Err(error) => {
            tracing::error!(error = %chain(&error), "the configuration cannot be used, so the built-in one runs");
            (Config::builtin(), SettingsLayer::default(), Some(error))
        }
    }
}

/// `path` as it is named and, when it resolves to another spelling, as it resolves. Start-up
/// only: the temporary folder is resolved once here, before the window opens, so the core
/// never reads the disk for it.
fn both_spellings(path: PathBuf) -> Vec<MachinePath> {
    let resolved = partitur_process::canonical(&path)
        .ok()
        .filter(|resolved| *resolved != path);
    std::iter::once(path)
        .chain(resolved)
        .map(MachinePath::local)
        .collect()
}

/// `error` and each error that caused it, joined by colons.
fn chain(error: &dyn Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(source) = cause {
        text.push_str(": ");
        text.push_str(&source.to_string());
        cause = source.source();
    }
    text
}

/// Hands `app` the port `config.toml` is read and written through, started on `setup`, and
/// returns the receiver of its answers. A configuration that could not be used, `failed`, is
/// reported after the port is set, since the report reads through it.
fn config_port(
    app: &mut App,
    setup: ConfigSetup,
    failed: Option<&ConfigError>,
) -> UnboundedReceiver<ConfigEvent> {
    let (port, events) = DiskConfigFile::start(setup);
    app.set_config_file(Box::new(port));
    if let Some(error) = failed {
        app.config_failed(&chain(error));
    }
    events
}

/// Hands `app` the port each project's `settings.toml` is read and written through, started
/// on `paths`, and returns the receiver of its answers.
fn project_settings_port(
    app: &mut App,
    paths: StatePaths,
) -> UnboundedReceiver<ProjectSettingsEvent> {
    let (port, events) = DiskProjectSettingsFile::start(paths);
    app.set_project_settings_file(Box::new(port));
    events
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use partitur_core::testing::at;
    use std::fs;
    use std::io;

    use super::*;

    /// A config file holding `text` in a fresh folder, and the folder that keeps it alive.
    fn file(text: &str) -> (tempfile::TempDir, PathBuf) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config.toml");
        fs::write(&path, text).unwrap();
        (folder, path)
    }

    #[test]
    fn a_folder_is_named_as_given_and_as_it_resolves() {
        let folder = tempfile::tempdir().unwrap();
        let real = partitur_process::canonical(folder.path()).unwrap();
        let missing = real.join("missing");

        assert_eq!(both_spellings(real.clone()), [at(&real)]);
        assert_eq!(both_spellings(missing.clone()), [at(missing)]);
        #[cfg(unix)]
        {
            let link = real.join("link");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert_eq!(both_spellings(link.clone()), [at(link), at(real)]);
        }
    }

    #[test]
    fn a_broken_config_starts_on_the_builtin_one() {
        let (_folder, path) = file("a = ");

        let (config, layer, error) = load_config(&path);

        assert_eq!(config, Config::builtin());
        assert_eq!(layer, SettingsLayer::default());
        assert!(
            matches!(error, Some(ConfigError::Parse { .. })),
            "{error:?}"
        );
    }

    #[test]
    fn a_config_with_an_invalid_setting_starts_on_the_builtin_one() {
        let (_folder, path) = file("notify = [\"x\"]\n[backends.work]\ncommand = \"/bin/sh\"\n");

        let (config, layer, error) = load_config(&path);

        assert_eq!(config, Config::builtin());
        assert_eq!(layer, SettingsLayer::default());
        assert!(
            matches!(error, Some(ConfigError::Setting { key: "notify", .. })),
            "{error:?}"
        );
    }

    #[test]
    fn a_valid_or_missing_config_is_used_as_it_is() {
        let (folder, path) =
            file("link_opener = \"open-it\"\n[backends.work]\ncommand = \"/bin/sh\"\n");

        let (config, layer, error) = load_config(&path);

        assert!(error.is_none());
        assert_eq!(layer, global_settings(&config, &path).unwrap());
        assert_ne!(layer, SettingsLayer::default());
        assert_eq!(config.backends.len(), 1);
        assert_ne!(config, Config::builtin());

        let (missing, _, error) = load_config(&folder.path().join("none.toml"));
        assert!(error.is_none());
        assert_eq!(missing, Config::builtin());
    }

    #[test]
    fn the_chain_names_every_cause() {
        let (_folder, path) = file("a = ");
        let (_, _, error) = load_config(&path);

        let text = chain(&error.unwrap());

        assert!(
            text.starts_with("failed to parse the config file"),
            "{text}"
        );
        assert!(text.contains(": "), "{text}");
        assert_eq!(chain(&io::Error::other("plain")), "plain");
    }
}
