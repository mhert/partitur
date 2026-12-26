//! The configuration file's format and its loading: the [`Config`] the TOML file deserializes
//! into, with its backends ([`BackendConfig`]), and the [`ConfigError`] every step of the
//! configuration reports.
//!
//! [`Config::load`] reads and validates the file ([`parse`] validates its text), so a loaded configuration always names a
//! default backend it configures; without a file it is [`Config::builtin`], and a file without a
//! `backends` table has the built-in backend too. [`listing`] turns a configuration into the backend
//! list the core and the UI show, [`hosts`] into the hosts the app can use and [`update_check`]
//! into whether a newer release is looked for.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::{fs, io};

use partitur_backend_acp::{ADAPTER_COMMAND, ThinkingDisplay};
use partitur_core::{
    BackendId, BackendInfo, FileOpener, FileOpenerError, HostConfig, HostId, InvalidAddress,
    SettingError,
};
use serde::Deserialize;

/// The name of the one backend there is without a configuration file.
const BUILTIN_BACKEND: &str = "claude";

/// Everything the configuration file sets.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The backend new sessions run on; may be left out when only one is configured.
    pub default: Option<BackendId>,
    /// The configured backends, by name; the built-in one when the file has no `backends`.
    #[serde(default = "builtin_backends")]
    pub backends: BTreeMap<BackendId, BackendConfig>,
    /// The global pattern for where new worktrees are created; see
    /// [`global_settings`](super::global_settings).
    #[serde(default)]
    pub worktree_path: Option<String>,
    /// The global command clicked links are opened with; see
    /// [`global_settings`](super::global_settings).
    #[serde(default)]
    pub link_opener: Option<String>,
    /// The global command clicked files and folders are opened with; see
    /// [`global_settings`](super::global_settings).
    #[serde(default)]
    pub file_opener: Option<String>,
    /// The events a desktop notification is sent for, by name; see
    /// [`global_settings`](super::global_settings).
    #[serde(default)]
    pub notify: Option<Vec<String>>,
    /// The command patterns an orchestrator may run without asking; see
    /// [`global_settings`](super::global_settings).
    #[serde(default)]
    pub allowed_commands: Option<Vec<String>>,
    /// The model that judges an orchestrator's commands, `<backend>/<model>`; see
    /// [`global_settings`](super::global_settings).
    #[serde(default)]
    pub command_check_model: Option<String>,
    /// The removed `window_frame` setting, kept only so a file that still has it loads; its
    /// value is ignored.
    #[serde(default)]
    pub window_frame: Option<toml::Value>,
    /// Whether Partitur asks GitHub for a newer release; on by default.
    #[serde(default)]
    pub update_check: Option<bool>,
    /// The other computers whose projects the app opens, by name; see [`hosts`].
    #[serde(default)]
    pub hosts: BTreeMap<HostId, HostTable>,
    /// How `partitur serve` runs on this computer.
    #[serde(default)]
    pub serve: ServeTable,
}

/// One host as the file has it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostTable {
    /// Where the host is reached: a name or an IP address, with or without a port.
    pub address: String,
    /// The command this computer opens the host's files with.
    #[serde(default)]
    pub file_opener: Option<String>,
}

/// What the file says about `partitur serve`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServeTable {
    /// The IP address and the port it listens on, unless the command line names others.
    #[serde(default)]
    pub listen: Option<SocketAddr>,
}

/// The hosts `config` names, by name. `path` is the config file, named in the error.
///
/// # Errors
///
/// Returns [`ConfigError::Host`] when the address of a host is none or its `file_opener` cannot be
/// used.
pub fn hosts(config: &Config, path: &Path) -> Result<Vec<HostConfig>, ConfigError> {
    let host = |(host, table): (&HostId, &HostTable)| {
        host_config(host, table).map_err(|source| ConfigError::Host {
            path: path.to_path_buf(),
            host: host.clone(),
            source,
        })
    };
    config.hosts.iter().map(host).collect()
}

/// The host that `table` describes.
fn host_config(host: &HostId, table: &HostTable) -> Result<HostConfig, HostError> {
    let opener = table.file_opener.as_deref().map(FileOpener::parse);
    Ok(HostConfig {
        host: host.clone(),
        address: table.address.parse()?,
        file_opener: opener.transpose()?,
    })
}

/// Why a host of the file cannot be used.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum HostError {
    /// Its address is none.
    #[error("its address is {0}")]
    Address(#[from] InvalidAddress),
    /// Its files cannot be opened like that.
    #[error(transparent)]
    FileOpener(#[from] FileOpenerError),
}

/// Whether `config` lets Partitur check for a newer release: on unless `update_check` is
/// `false`.
#[must_use]
pub fn update_check(config: &Config) -> bool {
    config.update_check.unwrap_or(true)
}

/// How one backend's agent adapter is started.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackendConfig {
    /// The adapter program; a bare name is looked up on `PATH`.
    pub command: PathBuf,
    /// The adapter's arguments; none by default.
    #[serde(default)]
    pub args: Vec<String>,
    /// Extra environment variables for the adapter; a value starting with `~` or `~/` has
    /// that part replaced by the home folder.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// How the agent's reasoning is reported; summarized by default.
    #[serde(default, with = "ThinkingDisplayDef")]
    pub thinking: ThinkingDisplay,
}

/// The file's spelling of [`ThinkingDisplay`]: `"summarized"` or `"omitted"`.
#[derive(Deserialize)]
#[serde(remote = "ThinkingDisplay", rename_all = "lowercase")]
enum ThinkingDisplayDef {
    Summarized,
    Omitted,
}

/// Why the configuration could not be used.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ConfigError {
    /// The file exists but could not be read.
    #[error("failed to read the config file {}", path.display())]
    Io {
        /// The file.
        path: PathBuf,
        /// The read error.
        source: io::Error,
    },
    /// The file is not valid TOML or does not match the expected keys.
    #[error("failed to parse the config file {}", path.display())]
    Parse {
        /// The file.
        path: PathBuf,
        /// The parse error, with the line and column.
        source: toml::de::Error,
    },
    /// A backend's adapter command is a bare name found in no folder of `PATH`.
    #[error("the adapter command {} of backend {backend} is not on PATH", command.display())]
    CommandNotFound {
        /// The backend whose command is missing.
        backend: BackendId,
        /// The configured command.
        command: PathBuf,
    },
    /// The file's `backends` table is empty.
    #[error("the config file {} configures no backend", path.display())]
    NoBackends {
        /// The file.
        path: PathBuf,
    },
    /// The file's `default` names a backend it does not configure.
    #[error(
        "the config file {} names {default} as the default backend, which it does not configure",
        path.display()
    )]
    UnknownDefault {
        /// The file.
        path: PathBuf,
        /// The named default.
        default: BackendId,
    },
    /// A setting of the file, `worktree_path`, `link_opener`, `file_opener`, `notify`,
    /// `allowed_commands` or `command_check_model`, has an invalid value.
    #[error("invalid {key} in the config file {}", path.display())]
    Setting {
        /// The file.
        path: PathBuf,
        /// The setting's key.
        key: &'static str,
        /// Why the value is invalid.
        source: SettingError,
    },
    /// A host of the file has an address or a `file_opener` that cannot be used.
    #[error("invalid host {host} in the config file {}", path.display())]
    Host {
        /// The file.
        path: PathBuf,
        /// The host.
        host: HostId,
        /// What is wrong with it.
        source: HostError,
    },
    /// The file configures more than one backend and names none as the default.
    #[error(
        "the config file {} configures several backends but names no default",
        path.display()
    )]
    MissingDefault {
        /// The file.
        path: PathBuf,
    },
    /// A configuration built in code names no default among its backends. A file never gets
    /// here: [`Config::load`] refuses it with [`NoBackends`](Self::NoBackends),
    /// [`UnknownDefault`](Self::UnknownDefault) or [`MissingDefault`](Self::MissingDefault).
    #[error("the configuration names no default backend it configures")]
    NoDefault,
}

impl Config {
    /// Reads the configuration at `path`; a file that does not exist yields
    /// [`Config::builtin`]. A `window_frame` left from an older version is logged as ignored,
    /// here only, so that the settings dialog's reads of the file do not repeat the warning.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::Io`] when the file exists but cannot be read,
    /// [`ConfigError::Parse`] when it is not valid TOML, has a key Partitur does not know, a
    /// value of the wrong kind, an invalid backend name or a backend without a `command`,
    /// [`ConfigError::NoBackends`] when its `backends` table is empty,
    /// [`ConfigError::UnknownDefault`] when its `default` names no configured backend and
    /// [`ConfigError::MissingDefault`] when it configures several backends without a
    /// `default`.
    ///
    /// # Examples
    ///
    /// ```ignore
    /// let dir = tempfile::TempDir::new()?;
    /// let path = dir.path().join("config.toml");
    /// std::fs::write(
    ///     &path,
    ///     "default = \"main\"\n\
    ///      [backends.main]\ncommand = \"claude-agent-acp\"\n\
    ///      [backends.work]\ncommand = \"claude-agent-acp\"\n\
    ///      env = { CLAUDE_CONFIG_DIR = \"~/.claude-work\" }\n",
    /// )?;
    ///
    /// let config = Config::load(&path)?;
    /// assert_eq!(config.backends.len(), 2);
    /// assert_eq!(config.default.map(|id| id.to_string()).as_deref(), Some("main"));
    /// ```
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::builtin()),
            Err(source) => {
                return Err(ConfigError::Io {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };
        let config = parse(&text, path)?;
        if config.window_frame.is_some() {
            tracing::warn!(
                path = %path.display(),
                "window_frame is no longer supported and is ignored"
            );
        }
        Ok(config)
    }

    /// The configuration without a file: one backend named `claude` running the Claude Code
    /// adapter `claude-agent-acp`, without arguments or extra environment and with summarized
    /// thinking.
    pub fn builtin() -> Self {
        let backends = builtin_backends();
        Self {
            default: backends.keys().next().cloned(),
            backends,
            worktree_path: None,
            link_opener: None,
            file_opener: None,
            command_check_model: None,
            notify: None,
            allowed_commands: None,
            window_frame: None,
            update_check: None,
            hosts: BTreeMap::new(),
            serve: ServeTable::default(),
        }
    }

    /// The backend new sessions run on: `default` when it names a configured backend, else
    /// the only configured one; `None` when neither applies.
    fn effective_default(&self) -> Option<BackendId> {
        match &self.default {
            Some(default) => self.backends.contains_key(default).then(|| default.clone()),
            None if self.backends.len() == 1 => self.backends.keys().next().cloned(),
            None => None,
        }
    }
}

/// The backends of a file without a `backends` table, and of no file.
fn builtin_backends() -> BTreeMap<BackendId, BackendConfig> {
    let adapter = BackendConfig {
        command: PathBuf::from(ADAPTER_COMMAND),
        args: Vec::new(),
        env: BTreeMap::new(),
        thinking: ThinkingDisplay::Summarized,
    };
    // The name follows the id rule, so there is always one.
    let claude = BackendId::try_from(BUILTIN_BACKEND).ok();
    claude.map(|id| (id, adapter)).into_iter().collect()
}

/// The configuration the text `text` of the file at `path` sets, validated as
/// [`Config::load`] validates a read file; `path` is named in the errors.
///
/// # Errors
///
/// Returns [`ConfigError::Parse`] when `text` is not valid TOML, has a key Partitur does not
/// know, a value of the wrong kind, an invalid backend name or a backend without a `command`,
/// [`ConfigError::NoBackends`] when its `backends` is empty, [`ConfigError::UnknownDefault`]
/// when its `default` names no configured backend and [`ConfigError::MissingDefault`] when it
/// configures several backends without a `default`.
pub fn parse(text: &str, path: &Path) -> Result<Config, ConfigError> {
    let config: Config = toml::from_str(text).map_err(|source| ConfigError::Parse {
        path: path.to_path_buf(),
        source,
    })?;
    if config.effective_default().is_some() {
        return Ok(config);
    }
    let path = path.to_path_buf();
    Err(match config.default {
        _ if config.backends.is_empty() => ConfigError::NoBackends { path },
        Some(default) => ConfigError::UnknownDefault { path, default },
        None => ConfigError::MissingDefault { path },
    })
}

/// The backends `config` names, as the core and the UI show them sorted by id, and the one new
/// sessions run on.
///
/// The list shows each backend's command as configured, even when it runs through `npx`.
///
/// # Errors
///
/// Returns [`ConfigError::NoDefault`] when `config` names no default it configures (which a
/// loaded configuration always does).
pub fn listing(config: &Config) -> Result<(Vec<BackendInfo>, BackendId), ConfigError> {
    let default = config.effective_default().ok_or(ConfigError::NoDefault)?;
    let infos = config
        .backends
        .iter()
        .map(|(id, entry)| BackendInfo {
            id: id.clone(),
            name: id.to_string(),
            command: entry.command.display().to_string(),
        })
        .collect();
    Ok((infos, default))
}
