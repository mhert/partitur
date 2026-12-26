//! The port Partitur reads and edits `config.toml` through, and the vocabulary it speaks.
//!
//! [`ConfigFile`] is a command port like [`Files`](crate::Files): each method queues a request
//! and returns at once, and the outcome arrives later as one [`ConfigEvent`] naming the same
//! [`ConfigRequestId`], so the core never waits on the disk.
//!
//! A [`ConfigFile::read`] answers with a [`ConfigSnapshot`]: the file's path, the
//! [`Fingerprint`] of its bytes, the [`ConfigValues`] it holds as the settings dialog shows
//! them, and the [`AppliedConfig`] the core would run with, or the [`ConfigProblem`] that keeps
//! it from applying. A [`ConfigFile::write`] applies one [`ConfigEdit`] to the file, but only
//! while the file still has the fingerprint the caller last saw; otherwise it is refused with
//! [`WriteRefusal::Conflict`] and nothing is written. A [`ConfigFile::check_command`] tells
//! whether an adapter command can be found.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;

use thiserror::Error;

use crate::file_opener::FileOpener;
use crate::ids::{BackendId, BackendInfo, HostId};
use crate::net_address::NetAddress;
use crate::settings::SettingsLayer;

/// A command port to `config.toml`, like [`Files`](crate::Files): every method queues a
/// request and returns at once; the outcome arrives later as one [`ConfigEvent`] naming the
/// same `request`.
pub trait ConfigFile: Send {
    /// Queues a read of the file, answered with [`ConfigEvent::Read`].
    fn read(&self, request: ConfigRequestId);

    /// Queues `edit`, to be applied only if the file still has the `expected` fingerprint.
    /// It is answered with [`ConfigEvent::Written`], or with [`ConfigEvent::Refused`] when
    /// the file changed, the edit would make the file invalid or the disk failed.
    fn write(&self, request: ConfigRequestId, edit: ConfigEdit, expected: Fingerprint);

    /// Queues a look for the adapter `command`, answered with [`ConfigEvent::CommandChecked`].
    fn check_command(&self, request: ConfigRequestId, command: String);
}

/// A [`ConfigFile`] that answers nothing: the port an [`App`](crate::App) has until it is
/// given a real one.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoConfigFile;

impl ConfigFile for NoConfigFile {
    fn read(&self, _request: ConfigRequestId) {}

    fn write(&self, _request: ConfigRequestId, _edit: ConfigEdit, _expected: Fingerprint) {}

    fn check_command(&self, _request: ConfigRequestId, _command: String) {}
}

/// Correlates a request queued through the [`ConfigFile`] port with the event that answers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConfigRequestId(pub u64);

impl fmt::Display for ConfigRequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "config-{}", self.0)
    }
}

/// A hash of the bytes of `config.toml`, to notice that the file changed between a read and a
/// write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Fingerprint(pub u64);

impl Fingerprint {
    /// The fingerprint of a file that does not exist.
    pub const MISSING: Self = Self(0);
}

/// Whether an agent's thinking is shown as a summary or left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Thinking {
    /// The thinking arrives as a summary.
    Summarized,
    /// The thinking is left out.
    Omitted,
}

/// One backend as `config.toml` spells it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendEntry {
    /// The adapter command to start.
    pub command: String,
    /// The arguments to start it with.
    pub args: Vec<String>,
    /// The environment variables to start it with.
    pub env: BTreeMap<String, String>,
    /// Whether the agent's thinking is summarized or omitted.
    pub thinking: Thinking,
}

/// One host as `config.toml` spells it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostEntry {
    /// Where it is reached.
    pub address: String,
    /// The command its files are opened with here, when the file sets one.
    pub file_opener: Option<String>,
}

/// One host the app can use, from a file that applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostConfig {
    /// What it is called.
    pub host: HostId,
    /// Where it is reached.
    pub address: NetAddress,
    /// The command its files are opened with here.
    pub file_opener: Option<FileOpener>,
}

/// One change to `config.toml`, applied by [`ConfigFile::write`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigEdit {
    /// Sets the worktree path pattern, or removes the key for `None`.
    WorktreePath(Option<String>),
    /// Sets the link opener command, or removes the key for `None`.
    LinkOpener(Option<String>),
    /// Sets the file opener command, or removes the key for `None`.
    FileOpener(Option<String>),
    /// Sets the model that judges an orchestrator's commands, or removes the key for `None`.
    CommandCheckModel(Option<String>),
    /// Sets the notification events: `None` removes the key, `Some` of an empty list writes
    /// an empty list.
    Notify(Option<Vec<String>>),
    /// Turns the check for updates on or off.
    UpdateCheck(bool),
    /// Adds or replaces a backend. With a `previous` id the backend is renamed to `id`.
    PutBackend {
        /// The id the backend had before, when it is renamed.
        previous: Option<BackendId>,
        /// The id the backend has afterwards.
        id: BackendId,
        /// What the backend is.
        entry: BackendEntry,
    },
    /// Removes a backend.
    RemoveBackend(BackendId),
    /// Makes this backend the default one.
    SetDefault(BackendId),
    /// Adds or replaces a host. A host is never renamed, since its projects name it.
    PutHost {
        /// What the host is called.
        id: HostId,
        /// Where it is.
        entry: HostEntry,
    },
    /// Removes a host.
    RemoveHost(HostId),
}

/// What `config.toml` holds, as the settings dialog shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigValues {
    /// The worktree path pattern, when the file sets one.
    pub worktree_path: Option<String>,
    /// The link opener command, when the file sets one.
    pub link_opener: Option<String>,
    /// The file opener command, when the file sets one.
    pub file_opener: Option<String>,
    /// The command check model, `<backend>/<model>`, when the file sets one.
    pub command_check_model: Option<String>,
    /// The notification events, when the file sets them.
    pub notify: Option<Vec<String>>,
    /// Whether Partitur checks for updates.
    pub update_check: bool,
    /// The default backend, when the file names one.
    pub default: Option<BackendId>,
    /// The backends the file defines, in id order; none means the built-in one is used.
    pub backends: Vec<(BackendId, BackendEntry)>,
    /// The backends whose command was not found.
    pub unresolved: BTreeSet<BackendId>,
    /// The hosts the file names, by name.
    pub hosts: Vec<(HostId, HostEntry)>,
}

/// What the core runs with, once `config.toml` applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedConfig {
    /// The global settings layer.
    pub global: SettingsLayer,
    /// The backends sessions can start with.
    pub backends: Vec<BackendInfo>,
    /// The backend new sessions start with.
    pub default: BackendId,
    /// Whether Partitur checks for updates.
    pub update_check: bool,
    /// The hosts that can be used, by name.
    pub hosts: Vec<HostConfig>,
}

/// Where in `config.toml` a [`ConfigProblem`] lies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProblemAt {
    /// A setting: `"worktree_path"`, `"link_opener"`, `"file_opener"`, `"notify"`,
    /// `"allowed_commands"` or `"command_check_model"`.
    Setting(&'static str),
    /// The backends: none defined, an unknown default or a missing one.
    Backends,
    /// The hosts: one whose address or file opener cannot be used.
    Hosts,
    /// The file as a whole: an unknown key or a value of the wrong type.
    File,
}

/// Why a file that parses does not apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigProblem {
    /// Where the problem lies.
    pub at: ProblemAt,
    /// What is wrong, as a sentence.
    pub message: String,
}

/// A read of `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigSnapshot {
    /// The path of the file.
    pub path: PathBuf,
    /// The fingerprint of its bytes, [`Fingerprint::MISSING`] when there is no file.
    pub fingerprint: Fingerprint,
    /// What the file holds.
    pub values: ConfigValues,
    /// What the core runs with, or why the file does not apply.
    pub applied: Result<AppliedConfig, ConfigProblem>,
}

/// Why `config.toml` could not be read.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ConfigFileError {
    /// The disk failed, with the system's message.
    #[error("{0}")]
    Io(String),
    /// The file is not valid TOML.
    #[error("{message} (line {line}, column {column})")]
    Syntax {
        /// What the parser objected to.
        message: String,
        /// The line it objected at, counted from one.
        line: usize,
        /// The column it objected at, counted from one.
        column: usize,
    },
}

/// Why a [`ConfigFile::write`] changed nothing.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum WriteRefusal {
    /// The file no longer has the fingerprint the caller expected.
    #[error("config.toml changed outside Partitur")]
    Conflict,
    /// The edit would leave the file invalid, for the reason given.
    #[error("{0}")]
    Invalid(String),
    /// The disk failed, with the system's message.
    #[error("{0}")]
    Io(String),
}

/// The outcome of one request queued through [`ConfigFile`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigEvent {
    /// The answer to [`ConfigFile::read`].
    Read {
        /// The request it answers.
        request: ConfigRequestId,
        /// The file as read, or why it could not be.
        outcome: Result<ConfigSnapshot, ConfigFileError>,
    },
    /// A [`ConfigFile::write`] was applied.
    Written {
        /// The request it answers.
        request: ConfigRequestId,
        /// The file as it is now.
        snapshot: ConfigSnapshot,
    },
    /// A [`ConfigFile::write`] changed nothing.
    Refused {
        /// The request it answers.
        request: ConfigRequestId,
        /// Why.
        reason: WriteRefusal,
    },
    /// The answer to [`ConfigFile::check_command`].
    CommandChecked {
        /// The request it answers.
        request: ConfigRequestId,
        /// The command that was looked for.
        command: String,
        /// Whether it was found.
        found: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_ids_and_errors_read_as_sentences() {
        assert_eq!(ConfigRequestId(3).to_string(), "config-3");
        let syntax = ConfigFileError::Syntax {
            message: "expected `=`".into(),
            line: 4,
            column: 7,
        };
        assert_eq!(syntax.to_string(), "expected `=` (line 4, column 7)");
        assert_eq!(ConfigFileError::Io("denied".into()).to_string(), "denied");
        assert_eq!(
            WriteRefusal::Conflict.to_string(),
            "config.toml changed outside Partitur"
        );
        assert_eq!(WriteRefusal::Invalid("bad".into()).to_string(), "bad");
        assert_eq!(WriteRefusal::Io("full".into()).to_string(), "full");
    }

    #[test]
    fn a_missing_file_has_the_zero_fingerprint() {
        assert_eq!(Fingerprint::MISSING, Fingerprint(0));
    }

    #[test]
    fn no_config_file_does_nothing() {
        let port = NoConfigFile;
        port.read(ConfigRequestId(1));
        port.write(
            ConfigRequestId(2),
            ConfigEdit::UpdateCheck(false),
            Fingerprint::MISSING,
        );
        port.check_command(ConfigRequestId(3), "agent".into());
    }
}
