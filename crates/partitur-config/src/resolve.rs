//! The resolution of the configured backends into the adapter configurations they start with.
//!
//! Each backend's command is taken from the release's adapter bundle, found on the `PATH` of
//! the process environment, or, for the default adapter command found nowhere, run through
//! `npx`; `~` in its `env` is expanded to the home folder.
//!
//! Backends are resolved on top of a process environment, such as the login shell's: its
//! variables come before a backend's `env`, which wins over them, and a bare command is looked
//! up on its `PATH` (else this process's). [`resolution`] is the one pipeline, resolving each
//! backend on its own: a missing command fails only the sessions of its backend and never
//! the start. It takes the adapter bundle of the release
//! ([`bundled_adapter`](super::bundled_adapter)), which the default adapter command prefers
//! over `PATH` and `npx` when Claude Code is installed. Every backend is then given Partitur's
//! instructions folder in the data folder (`StatePaths::instructions_dir`), below which each
//! connection's `partitur.instructions.md` holds its session's text, for agents such as GitHub
//! Copilot CLI that read it from there. On Windows every adapter is started through the binary's
//! own `--job-run` launcher ([`launcher`]). Both are applied in the pipeline, as its [`Launch`]
//! says.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use directories::BaseDirs;
use partitur_backend_acp::{ADAPTER_COMMAND, ADAPTER_PACKAGE, AcpConfig, AgentKind, Resolution};
use partitur_core::{BackendId, SessionFailure};

use super::bundle::{BundledLaunch, bundled_launch};
use super::lookup::process_lookup;
use super::{BackendConfig, BundledAdapter, Config, ConfigError, Lookup};

/// What the adapter runtime starts sessions with once the process environment `base` is known:
/// every backend `config` names, resolved as [`resolve_each`] does, a backend whose command
/// is missing carrying that error's message as [`SessionFailure::Unresolved`] instead. Opening a
/// session on such a backend then fails with the message while every other backend works.
pub fn resolution(
    config: &Config,
    base: &[(String, String)],
    bundle: Option<&BundledAdapter>,
    launch: &Launch,
) -> Resolution {
    resolve_each(
        config,
        &process_lookup(base),
        &home_folder(),
        base,
        bundle,
        launch,
    )
    .into_iter()
    .map(|(id, result)| {
        let result = result.map_err(|error| SessionFailure::Unresolved(error.to_string()));
        (id, result)
    })
    .collect()
}

/// The launcher every adapter is started through, the binary's own `current_exe` in its
/// `--job-run` mode, when `windows`: there that ends an adapter's whole process tree when its
/// session stops. Elsewhere, or without a known executable, adapters start directly.
#[must_use]
pub fn launcher(windows: bool, current_exe: Option<PathBuf>) -> Option<PathBuf> {
    current_exe.filter(|_| windows)
}

/// How every resolved backend's adapter is started: through the `launcher`, if there is one, and given the `instructions` folder, if
/// there is one. The backend list keeps showing the configured commands, and a backend that
/// failed keeps its error.
#[derive(Debug, Clone, Default)]
pub struct Launch {
    /// The launcher every adapter runs under (see [`launcher`]).
    pub launcher: Option<PathBuf>,
    /// The folder below which each session's text is written (`StatePaths::instructions_dir`).
    pub instructions: Option<PathBuf>,
}

impl Launch {
    /// `acp` given the instructions folder and started through the launcher.
    fn apply(&self, acp: AcpConfig) -> AcpConfig {
        let acp = match &self.instructions {
            Some(dir) => with_instructions(acp, dir),
            None => acp,
        };
        match &self.launcher {
            Some(launcher) => with_launcher(acp, launcher),
            None => acp,
        }
    }
}

/// `acp` started through `launcher`: the launcher runs as `launcher --job-run -- <command>
/// <args…>`, with the environment and the thinking display unchanged.
#[must_use]
pub fn with_launcher(acp: AcpConfig, launcher: &Path) -> AcpConfig {
    let args = ["--job-run".to_owned(), "--".to_owned()]
        .into_iter()
        .chain([acp.command.to_string_lossy().into_owned()])
        .chain(acp.args)
        .collect();
    AcpConfig {
        command: launcher.to_path_buf(),
        args,
        ..acp
    }
}

/// `acp` with the instructions folder `dir`.
fn with_instructions(acp: AcpConfig, dir: &Path) -> AcpConfig {
    AcpConfig {
        instructions_dir: Some(dir.to_path_buf()),
        ..acp
    }
}

/// Resolves every backend `config` names on its own, looking commands up with `lookup`,
/// expanding `~` to `home` and starting each adapter as `launch` says.
///
/// A command with a folder in it runs as configured, as does a bare name found as a file in
/// one of the folders. The default adapter command found nowhere falls back to running the
/// pinned Claude Code adapter package through `npx`, with the configured arguments after the
/// package name. Each backend's environment is `base` followed by its `env` in name order, so
/// a configured variable wins over one of `base`, a value of `~` or starting with `~/` having
/// that `~` replaced by `home`; the adapter's transport sets the thinking variable after them.
/// Each backend is told the agent its configured command names ([`AgentKind::of_command`]),
/// so that only that agent's environment and arguments are added to its process; a command
/// that names none, such as a wrapper script, gets every agent's.
/// Each resolved backend is logged with its command and whether the fallback applied.
///
/// A backend whose command is exactly the default adapter command first tries the `bundle`:
/// when there is one, and both a `node` (the bundled one, else one found by `lookup`) and
/// `claude` are found, it runs `node <bundled entry> <configured args…>` with the
/// `CLAUDE_CODE_EXECUTABLE` variable naming the found `claude` after its environment. Without
/// either, the resolution goes on as above with the `PATH` and then `npx`.
///
/// A backend whose command is a bare name other than the default adapter command, found
/// nowhere, has its [`ConfigError::CommandNotFound`] and leaves the others resolved.
pub fn resolve_each(
    config: &Config,
    lookup: &Lookup,
    home: &Path,
    base: &[(String, String)],
    bundle: Option<&BundledAdapter>,
    launch: &Launch,
) -> HashMap<BackendId, Result<AcpConfig, ConfigError>> {
    config
        .backends
        .iter()
        .map(|(id, entry)| {
            let resolved =
                resolve_entry(id, entry, lookup, home, base, bundle).map(|acp| launch.apply(acp));
            (id.clone(), resolved)
        })
        .collect()
}

/// Whether the adapter command of `entry` can be started, as [`resolve_each`] would resolve
/// it with `lookup` and `bundle`: a command with a folder in it, a bare name `lookup` finds and
/// the default adapter command (which falls back to `npx`) can; any other bare name cannot.
pub(crate) fn command_found(
    entry: &BackendConfig,
    lookup: &Lookup,
    bundle: Option<&BundledAdapter>,
) -> bool {
    start_of(entry, lookup, bundle).is_some()
}

/// How the adapter configured as `entry` starts, as [`resolve_each`] describes; `None` for a bare name other than the default adapter command found nowhere.
fn start_of(
    entry: &BackendConfig,
    lookup: &Lookup,
    bundle: Option<&BundledAdapter>,
) -> Option<Start> {
    let bundled = bundle
        .filter(|_| entry.command == Path::new(ADAPTER_COMMAND))
        .and_then(|bundle| bundled_launch(bundle, lookup));
    let has_folder = entry
        .command
        .parent()
        .is_some_and(|folder| !folder.as_os_str().is_empty());
    let found = if has_folder {
        None
    } else {
        lookup.find(&entry.command)
    };
    let installed = has_folder || found.is_some();
    let npx = !installed && entry.command == Path::new(ADAPTER_COMMAND);
    let (command, args) = if let Some(launch) = &bundled {
        let args = std::iter::once(launch.entry.as_os_str().to_string_lossy().into_owned())
            .chain(entry.args.iter().cloned())
            .collect();
        (launch.node.clone(), args)
    } else if installed {
        let command = found
            .filter(|_| lookup.full_path)
            .unwrap_or_else(|| entry.command.clone());
        (command, entry.args.clone())
    } else if npx {
        let args = ["--yes", ADAPTER_PACKAGE]
            .into_iter()
            .map(str::to_owned)
            .chain(entry.args.iter().cloned())
            .collect();
        let command = lookup
            .find(Path::new("npx"))
            .filter(|_| lookup.full_path)
            .unwrap_or_else(|| PathBuf::from("npx"));
        (command, args)
    } else {
        return None;
    };
    Some(Start {
        command,
        args,
        npx,
        bundled,
    })
}

/// How an adapter starts, as [`start_of`] works it out.
struct Start {
    /// The program run.
    command: PathBuf,
    /// Its arguments.
    args: Vec<String>,
    /// Whether it runs the adapter package through `npx`.
    npx: bool,
    /// The bundled adapter's launch, when it is used.
    bundled: Option<BundledLaunch>,
}

/// How to start the adapter of the backend `id`, configured as `entry`.
fn resolve_entry(
    id: &BackendId,
    entry: &BackendConfig,
    lookup: &Lookup,
    home: &Path,
    base: &[(String, String)],
    bundle: Option<&BundledAdapter>,
) -> Result<AcpConfig, ConfigError> {
    let Some(Start {
        command,
        args,
        npx,
        bundled,
    }) = start_of(entry, lookup, bundle)
    else {
        return Err(ConfigError::CommandNotFound {
            backend: id.clone(),
            command: entry.command.clone(),
        });
    };
    tracing::info!(
        backend = %id,
        command = %entry.command.display(),
        npx,
        bundled = bundled.is_some(),
        "resolved a backend"
    );
    let claude = bundled.map(|launch| {
        (
            "CLAUDE_CODE_EXECUTABLE".to_owned(),
            launch.claude.to_string_lossy().into_owned(),
        )
    });
    let env = base
        .iter()
        .cloned()
        .chain(
            entry
                .env
                .iter()
                .map(|(name, value)| (name.clone(), expand_home(value, home))),
        )
        .chain(claude)
        .collect();
    Ok(AcpConfig {
        command,
        args,
        env,
        thinking_display: entry.thinking,
        instructions_dir: None,
        // The configured command says which agent it is; what it is started through does not.
        agent: AgentKind::of_command(&entry.command),
    })
}

/// The user's home folder; without one a `~` stays as written.
fn home_folder() -> PathBuf {
    BaseDirs::new().map_or_else(|| PathBuf::from("~"), |dirs| dirs.home_dir().into())
}

/// `value` with a leading `~` (alone or followed by `/` or `\`) replaced by `home`; any other
/// value unchanged. Extra separators after the `~` are dropped, so the result stays under `home`
/// (joining an absolute rest would replace `home` altogether).
pub fn expand_home(value: &str, home: &Path) -> String {
    if value == "~" {
        home.display().to_string()
    } else if let Some(rest) = value
        .strip_prefix("~/")
        .or_else(|| value.strip_prefix("~\\"))
    {
        home.join(rest.trim_start_matches(['/', '\\']))
            .display()
            .to_string()
    } else {
        value.to_owned()
    }
}
