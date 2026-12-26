//! One machine's adapters: what runs the agents, git and the file reads on the computer this
//! process runs on.
//!
//! [`start`] starts them on the channels it is given and says what a user of them has to know of
//! this machine. The agents' tool server is started with them and belongs to the backend, so
//! dropping the backend ends the agents first and then the tools they call.

use std::path::{Path, PathBuf};

use directories::BaseDirs;
use partitur_backend_acp::{AcpBackend, AcpError, Reconfigurer};
use partitur_config::{
    BundledAdapter, Config, ConfigError, Launch, bundled_adapter, launcher, listing, resolution,
};
use partitur_core::{HostFacts, HtmlOffer, MachinePath, ToolNotes};
use partitur_git::GitCli;
use partitur_mcp::{McpError, ToolServer};
use partitur_process::ProcessEnv;
use partitur_remote::{LocalPorts, Sinks};
use partitur_store::{DiskFiles, FileStore, StatePaths};

/// What a machine's adapters are started on.
pub(crate) struct MachineSetup<'a> {
    /// Names the agent backends.
    pub(crate) config: &'a Config,
    /// Where the projects' settings, the pictures and the agents' instructions are kept.
    pub(crate) paths: &'a StatePaths,
    /// The environment of every child process, which may still be pending.
    pub(crate) process_env: &'a ProcessEnv,
    /// The running executable, `None` when it is not known.
    pub(crate) exe: Option<&'a Path>,
}

/// Why a machine's adapters do not start.
#[derive(Debug, thiserror::Error)]
pub(crate) enum MachineError {
    /// The tool server does not start.
    #[error(transparent)]
    Tools(#[from] McpError),
    /// The runtime of the agents' adapters does not start.
    #[error(transparent)]
    Agents(#[from] AcpError),
    /// The configuration names no backend that can be listed.
    #[error(transparent)]
    Config(#[from] ConfigError),
}

/// The running adapters of a machine, and what belongs to them.
pub(crate) struct MachinePorts {
    /// The adapters.
    pub(crate) local: LocalPorts,
    /// What the machine tells about itself.
    pub(crate) facts: HostFacts,
    /// The notes of the sessions' proposal tools, which the tool server reads.
    pub(crate) notes: ToolNotes,
    /// Switches the `show_html` tool on.
    pub(crate) html: HtmlOffer,
    /// Hands the backend the agents of a changed configuration.
    pub(crate) reconfigurer: Reconfigurer,
    /// The adapter a release ships beside the executable, if it does.
    pub(crate) bundle: Option<BundledAdapter>,
    /// How each agent's adapter is started.
    pub(crate) launch: Launch,
}

/// Starts this computer's adapters on `setup`, which report into `sinks`.
///
/// # Errors
///
/// Returns [`MachineError::Tools`] when the tool server does not start, [`MachineError::Config`]
/// when the backends of the configuration cannot be listed, and [`MachineError::Agents`] when
/// the runtime of the agents' adapters does not start.
pub(crate) fn start(setup: &MachineSetup<'_>, sinks: &Sinks) -> Result<MachinePorts, MachineError> {
    // The backend and the tool server share one channel, so what an agent reports through a tool
    // arrives before the end of the turn it was made in.
    let tool_server = ToolServer::start(sinks.backend.clone(), sinks.calls.clone())?;
    let endpoints = tool_server.endpoints();
    let (notes, html) = (tool_server.tool_notes(), tool_server.html_offer());
    let launch = Launch {
        // On Windows every adapter runs under this binary's `--job-run` launcher.
        launcher: launcher(cfg!(windows), setup.exe.map(Path::to_path_buf)),
        // Written by the runtime, off this thread, once the backends are known.
        instructions: Some(setup.paths.instructions_dir()),
    };
    // A release ships the adapter beside the executable, which wins over `PATH` and `npx`.
    let bundle = setup
        .exe
        .and_then(|exe| bundled_adapter(exe, cfg!(windows), cfg!(target_os = "macos")));
    let (backends, default) = listing(setup.config)?;
    // The backends resolve on the runtime's thread once the process environment is known, on
    // every platform, so a missing command fails only the sessions opened on its backend and
    // never the start.
    let resolve = {
        let (config, pending) = (setup.config.clone(), setup.process_env.clone());
        let (bundle, launch) = (bundle.clone(), launch.clone());
        move || resolution(&config, &pending.wait(), bundle.as_ref(), &launch)
    };
    let backend =
        AcpBackend::start_deferred(resolve, endpoints, tool_server, sinks.backend.clone())?;
    let reconfigurer = backend.reconfigurer();
    let git = GitCli::start_on(sinks.git.clone()).with_process_env(setup.process_env.clone());
    // Every read of the file system, such as the scan of a folder opened as a project, runs on
    // a thread of its own.
    let files = DiskFiles::start_on(FileStore::new(setup.paths.clone()), sinks.files.clone());
    Ok(MachinePorts {
        local: LocalPorts {
            backend: Box::new(backend),
            git: Box::new(git),
            files: Box::new(files),
        },
        facts: HostFacts {
            home: BaseDirs::new().map(|dirs| MachinePath::local(dirs.home_dir())),
            temp_dirs: both_spellings(std::env::temp_dir()),
            backends,
            default,
            config_error: None,
        },
        notes,
        html,
        reconfigurer,
        bundle,
        launch,
    })
}

/// `path` as it is named and, when it resolves to another spelling, as it resolves. The
/// temporary folder is resolved once here, as the adapters start, so the core never reads the
/// disk for it.
fn both_spellings(path: PathBuf) -> Vec<MachinePath> {
    let resolved = partitur_process::canonical(&path)
        .ok()
        .filter(|resolved| *resolved != path);
    std::iter::once(path)
        .chain(resolved)
        .map(MachinePath::local)
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use partitur_core::testing::at;

    use super::*;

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
}
