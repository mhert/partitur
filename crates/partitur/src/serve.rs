//! `partitur serve`: this computer's agents, git and files for another Partitur.
//!
//! [`serve`] listens until the process is asked to stop, by SIGINT, SIGTERM or SIGHUP and on
//! Windows by Ctrl-C. SIGHUP, which a closed terminal sends, ends it also when it was started
//! with `nohup`. It opens no window and has no app: the Partitur that connects has both, and keeps the
//! projects and the conversations. Each connection gets adapters of its own, started by
//! [`machine`], which end with it. `config.toml` is read anew for each, so a changed one applies
//! from the next connection on. One that cannot be used is logged, and the built-in
//! configuration takes its place.
//!
//! It lets in the laptops that were paired with it and nobody else. Which these are, and the
//! identity the laptops know this computer by, is in the files of [`HostFiles`]. One that cannot be
//! read stops the start.
//!
//! Everything it writes goes below the folder `serve` of the data folder. It therefore runs beside
//! a window on the same data folder, but not beside another `serve`, which a lock in that folder
//! sees to. Standard output says where the program listens, once it does.

use std::future::Future;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use anyhow::Context;
use futures::channel::mpsc::unbounded;
use partitur_core::Version;
use partitur_process::ProcessEnv;
use partitur_remote::{Access, HostPorts, Hosting, LoopbackAddr, Server, Sinks};
use partitur_store::StatePaths;

use crate::compose::load_config;
use crate::machine::{self, MachineError, MachineSetup};
use crate::pairings::HostFiles;

/// Serves this computer's agents on `listen` until the process is asked to stop, and returns once
/// they have ended. The agents are those `config_file` names and run in `process_env`, which may
/// still be pending; `exe` is the running executable, as [`MachineSetup`] has it.
///
/// # Errors
///
/// Fails when another `serve` runs on `data_dir`, when the identity or a paired laptop cannot be read
/// from there, when the signals cannot be listened for, when `listen` cannot be listened on, and when
/// standard output is closed.
pub(crate) fn serve(
    listen: LoopbackAddr,
    config_file: PathBuf,
    data_dir: &Path,
    process_env: ProcessEnv,
    exe: Option<PathBuf>,
) -> anyhow::Result<()> {
    let files = HostFiles::under(data_dir);
    // Before anything else is written there, since this makes the folder for the user alone. Held
    // until the last agent has ended.
    let _lock = files.lock()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("failed to start the runtime")?;
    // From here on a signal ends the program in order, so before anybody is told of it.
    let stopped = {
        let _runtime = runtime.enter();
        asked_to_stop().context("failed to listen for the signals that end the program")?
    };
    let hosting = Hosting {
        listen,
        identity: files.identity()?,
        access: Access::new(files.laptops()?),
        version: Version::parse(env!("CARGO_PKG_VERSION"))?,
    };
    let paths = StatePaths::under(files.folder());
    let ports = move || ports(&config_file, &paths, &process_env, exe.as_deref());
    let server = Server::start(hosting, ports)?;
    announce(&mut io::stdout().lock(), server.address())
        .context("failed to say where the program listens")?;
    runtime.block_on(stopped);
    tracing::info!("asked to stop");
    // Waits until every agent has ended.
    drop(server);
    Ok(())
}

/// The adapters that serve one connection, on the configuration as it is now.
fn ports(
    config_file: &Path,
    paths: &StatePaths,
    process_env: &ProcessEnv,
    exe: Option<&Path>,
) -> Result<HostPorts, MachineError> {
    // The settings a configuration sets for all projects are the laptop's own.
    let (config, _, _) = load_config(config_file);
    let (backend, backend_events) = unbounded();
    let (git, git_events) = unbounded();
    let (files, files_events) = unbounded();
    let (calls, tool_calls) = unbounded();
    // This computer uses no host itself.
    let (hosts, _) = unbounded();
    let sinks = Sinks {
        backend,
        git,
        files,
        calls,
        hosts,
    };
    let setup = MachineSetup {
        config: &config,
        paths,
        process_env,
        exe,
    };
    let machine = machine::start(&setup, &sinks)?;
    Ok(HostPorts {
        backend: machine.local.backend,
        git: machine.local.git,
        files: machine.local.files,
        notes: machine.notes,
        html: machine.html,
        facts: machine.facts,
        backend_events,
        git_events,
        files_events,
        tool_calls,
    })
}

/// Writes to `out` where the program listens.
fn announce(out: &mut impl Write, address: SocketAddr) -> io::Result<()> {
    writeln!(out, "listening on {address}")?;
    out.flush()
}

/// Listens for SIGINT, SIGTERM and SIGHUP from the call on, which has to be made inside a runtime. What
/// it returns resolves at the first of them.
#[cfg(unix)]
fn asked_to_stop() -> io::Result<impl Future<Output = ()>> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut hangup = signal(SignalKind::hangup())?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
            _ = hangup.recv() => {}
        }
    })
}

/// Listens for Ctrl-C from the call on. What it returns resolves at the first.
#[cfg(windows)]
fn asked_to_stop() -> io::Result<impl Future<Output = ()>> {
    let mut ctrl_c = tokio::signal::windows::ctrl_c()?;
    Ok(async move {
        let _ = ctrl_c.recv().await;
    })
}
