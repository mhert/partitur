//! Composing the application: every adapter started on its port, the app loaded on them, and
//! the streams their answers arrive on.
//!
//! [`compose`] is the one place the application is wired together. The adapters that run the
//! agents, git and the file reads are started by [`machine`], and [`route`] puts them and the
//! hosts, the other machines the app works on, behind one set of ports. The program calls
//! [`compose`] before it opens the window, the `orchestrate` example calls it to run an
//! orchestration without one, and the tests call it to see that each port is answered. What only
//! a window needs (the widget engine, the desktop notifier, the update check) is added by the
//! caller.
//!
//! A `config.toml` that cannot be read or holds an invalid setting never stops the
//! composition: the app runs on the built-in configuration and keeps the error, which the
//! settings dialog shows.

use std::error::Error;
use std::path::{Path, PathBuf};

use crate::clock::SystemClock;
use anyhow::Context;
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use partitur_config::{
    Config, ConfigError, ConfigSetup, DiskConfigFile, global_settings, hosts, update_check,
};
use partitur_core::{
    App, BackendEvent, ConfigEvent, FilesEvent, GitEvent, GlobalSettings, HostEvent, HtmlOffer,
    ProjectSettingsEvent, Search, SearchEvent, SettingsLayer, StoreEvent, ToolCall, Version,
};
use partitur_process::ProcessEnv;
use partitur_remote::{HostAddress, RemoteHost, Sinks, route};
use partitur_store::{DiskProjectSettingsFile, DiskSearch, FileStore, FileWriter, StatePaths};

use crate::machine::{self, MachinePorts, MachineSetup};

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
    /// The other machines whose projects the application opens. Each is connected to in the
    /// background.
    pub hosts: Vec<HostAddress>,
}

/// The composed application: the app on its ports, and the stream of each port's answers.
///
/// The app owns the store's writer and the backend, which owns the tool server. Dropping the
/// app carries out every write still queued, then shuts the backend down and closes the
/// connection of each host. That may wait for the agents and, for at most about two seconds each,
/// for the hosts, so it is for the end of the program.
pub struct Composed {
    /// The application, loaded from the data folder.
    pub app: App,
    /// What the agents report, and the tools the tool server answered itself.
    pub backend_events: UnboundedReceiver<BackendEvent>,
    /// What is heard of the hosts; closed from the start when there is none.
    ///
    /// The end of a host's connection is reported last, after what was open there has ended. But
    /// those endings arrive on the other channels, so whoever reads several of them may see
    /// [`HostEvent::Lost`] first.
    pub host_events: UnboundedReceiver<HostEvent>,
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
/// Fails when the store's writer, the tool server or the adapter runtime cannot start, when the
/// connection to a host cannot be prepared (one that is not reached is a [`HostEvent::Lost`]), or
/// when the app cannot be loaded from the data folder.
pub fn compose(setup: Setup) -> anyhow::Result<Composed> {
    let Setup {
        config_file,
        data_dir,
        process_env,
        exe,
        hosts,
    } = setup;
    let (config, layer, config_error) = load_config(&config_file);
    let update_check = update_check(&config);
    let paths = StatePaths::under(&data_dir);
    // Every write after the start goes through this one thread, in order, so the window
    // never waits on the disk. The app owns the writer, and drops it before the backend.
    let (writer, store_events) =
        FileWriter::start(FileStore::new(paths.clone())).context("failed to start the store")?;
    let (backend_sink, backend_events) = unbounded();
    let (git_sink, git_events) = unbounded();
    let (files_sink, files_events) = unbounded();
    let (calls_sink, tool_calls) = unbounded();
    let (hosts_sink, host_events) = unbounded();
    let sinks = Sinks {
        backend: backend_sink,
        git: git_sink,
        files: files_sink,
        calls: calls_sink,
        hosts: hosts_sink,
    };
    let machine_setup = MachineSetup {
        config: &config,
        paths: &paths,
        process_env: &process_env,
        exe: exe.as_deref(),
    };
    let machine = machine::start(&machine_setup, &sinks)?;
    let hosts = hosts
        .into_iter()
        .map(|host| connect(host, &machine, &sinks))
        .collect::<anyhow::Result<_>>()?;
    // Without a host too, so that there is one path a request takes.
    let routed = route(machine.local, hosts, sinks);
    let global = GlobalSettings {
        layer,
        home: machine.facts.home,
        temp_dirs: machine.facts.temp_dirs,
    };
    // The search panel's searches of the sessions' conversations run on a worker thread too.
    let (search, search_events) = DiskSearch::start(paths.clone());
    // The writer builds the search files of older sessions only once the start's own reads
    // of the store are done, so they do not wait behind it.
    let backfill = writer.backfill_trigger();
    let mut app = App::load(
        routed.backend,
        Box::new(writer.store()),
        Box::new(writer),
        routed.git,
        routed.files,
        machine.facts.backends,
        machine.facts.default,
        global,
        Box::new(SystemClock),
    )?;
    // The tool server reads the note of each session's proposal tools, which the app writes.
    app.set_tool_notes(machine.notes);
    let config_events = config_port(
        &mut app,
        ConfigSetup {
            path: config_file,
            env: process_env,
            bundle: machine.bundle,
            launch: machine.launch,
            reconfigurer: Some(machine.reconfigurer),
        },
        config_error.as_ref(),
    );
    let project_settings_events = project_settings_port(&mut app, paths);
    backfill.start();
    Ok(Composed {
        app,
        backend_events,
        host_events,
        git_events,
        store_events,
        files_events,
        tool_calls,
        search: Box::new(search),
        search_events,
        config_events,
        project_settings_events,
        html_offer: machine.html,
        update_check,
    })
}

/// Connects to the host `to`, which reports into `sinks` as the adapters of this `machine` do. It
/// is told the same notes and the same offer of pages as they are.
fn connect(to: HostAddress, machine: &MachinePorts, sinks: &Sinks) -> anyhow::Result<RemoteHost> {
    let host = to.host.clone();
    let version = Version::parse(env!("CARGO_PKG_VERSION"))?;
    let (notes, html) = (machine.notes.clone(), machine.html.clone());
    RemoteHost::connect(to, version, notes, html, sinks.clone())
        .with_context(|| format!("failed to prepare the connection to {host}"))
}

/// The configuration `path` holds and the global settings layer it sets, or, when either
/// cannot be used, the built-in configuration, which sets no global setting, and the error.
/// The start goes on with the built-in one, and whoever asks for it may show the error, as the
/// settings dialog does.
pub(crate) fn load_config(path: &Path) -> (Config, SettingsLayer, Option<ConfigError>) {
    match usable_config(path) {
        Ok((config, layer)) => (config, layer, None),
        Err(error) => {
            tracing::error!(error = %chain(&error), "the configuration cannot be used, so the built-in one runs");
            (Config::builtin(), SettingsLayer::default(), Some(error))
        }
    }
}

/// The configuration `path` holds and the global settings layer it sets.
///
/// # Errors
///
/// Fails when the file cannot be read or holds anything that cannot be used.
pub(crate) fn usable_config(path: &Path) -> Result<(Config, SettingsLayer), ConfigError> {
    let config = Config::load(path)?;
    let layer = global_settings(&config, path)?;
    hosts(&config, path)?;
    Ok((config, layer))
}

/// `error` and each error that caused it, joined by colons.
pub(crate) fn chain(error: &dyn Error) -> String {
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
    fn a_config_with_an_invalid_host_starts_on_the_builtin_one() {
        let (_folder, path) =
            file("[hosts.pc]\naddress = \"http://pc\"\n[backends.work]\ncommand = \"/bin/sh\"\n");

        let (config, _, error) = load_config(&path);

        assert_eq!(config, Config::builtin());
        assert!(
            matches!(&error, Some(ConfigError::Host { host, .. }) if host.as_str() == "pc"),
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
