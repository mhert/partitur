//! The [`ConfigFile`] port on `config.toml` on the local disk.
//!
//! [`DiskConfigFile`] answers its requests on one thread of its own, one at a time and in the
//! order they were queued, so a write never races a read and the window never waits on the
//! disk. The thread waits for the process environment before its first answer: commands are
//! looked up on that environment's `PATH`, as the backends' resolution looks them up.
//!
//! A read answers the file's snapshot; a file that does not exist is the built-in
//! configuration. A write applies its edit to the file's text only while the file still has
//! the fingerprint the caller expected, keeping the user's comments and formatting, and is
//! refused when the edit would turn a valid file invalid or leave text that is not TOML; an
//! invalid file may be written while it stays invalid, so that it can be fixed one value at a
//! time. The new text replaces the file durably, creating its folder when it is missing; a
//! file that is a symbolic link stays one, the file it points to is replaced, and the file
//! keeps its permissions.
//! Whenever a read or a write finds a file that applies, the adapter runtime is handed the
//! backends it resolves to, so sessions started from then on run them; running sessions keep
//! theirs.
//!
//! Dropping the port ends its thread once the queued requests are answered. A port whose
//! thread is gone answers every request at once: a read and a write with an I/O error, a
//! check with not found.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use partitur_backend_acp::{Reconfigurer, ThinkingDisplay};
use partitur_core::{
    ConfigEdit, ConfigEvent, ConfigFile, ConfigFileError, ConfigRequestId, ConfigSnapshot,
    Fingerprint, WriteRefusal,
};
use partitur_process::ProcessEnv;
use partitur_store::write_durably;

use crate::config::{
    BackendConfig, BundledAdapter, Config, Launch, apply_edit, command_found, fingerprint, parse,
    process_lookup, resolution, snapshot,
};

/// The name of the port's thread.
const THREAD_NAME: &str = "config-file";

/// The message of every answer a port without its thread gives.
const GONE: &str = "the config file's thread is not running";

/// What [`DiskConfigFile`] reads, resolves and reconfigures with.
pub struct ConfigSetup {
    /// The path of `config.toml`.
    pub path: PathBuf,
    /// The process environment commands are looked up and resolved on.
    pub env: ProcessEnv,
    /// The release's adapter bundle, which the default adapter command prefers.
    pub bundle: Option<BundledAdapter>,
    /// How every resolved backend's adapter is started.
    pub launch: Launch,
    /// What hands the adapter runtime the backends of a file that applies; `None` hands them
    /// to nobody.
    pub reconfigurer: Option<Reconfigurer>,
}

/// A request queued for the port's thread.
#[derive(Debug)]
enum Request {
    /// A [`ConfigFile::read`].
    Read(ConfigRequestId),
    /// A [`ConfigFile::write`].
    Write(ConfigRequestId, ConfigEdit, Fingerprint),
    /// A [`ConfigFile::check_command`].
    Check(ConfigRequestId, String),
}

/// The [`ConfigFile`] port, reading and writing `config.toml` on a thread of its own.
#[derive(Debug)]
pub struct DiskConfigFile {
    requests: Sender<Request>,
    events: UnboundedSender<ConfigEvent>,
}

impl DiskConfigFile {
    /// Starts the port's thread on `setup`; every outcome arrives on the returned receiver.
    /// A thread that cannot be started is logged, and the port then answers as one whose
    /// thread is gone.
    pub fn start(setup: ConfigSetup) -> (Self, UnboundedReceiver<ConfigEvent>) {
        let (events, receiver) = unbounded();
        let (requests, queued) = mpsc::channel();
        let worker = Worker {
            setup,
            events: events.clone(),
        };
        let spawned = std::thread::Builder::new()
            .name(THREAD_NAME.to_owned())
            .spawn(move || worker.run(&queued));
        log_unstarted(spawned.map(drop));
        (Self { requests, events }, receiver)
    }

    /// Queues `request` for the thread, or answers it at once when the thread is gone.
    fn queue(&self, request: Request) {
        if let Err(mpsc::SendError(request)) = self.requests.send(request) {
            // A receiver that is gone wants no more outcomes.
            let _ = self.events.unbounded_send(unanswered(request));
        }
    }
}

impl ConfigFile for DiskConfigFile {
    fn read(&self, request: ConfigRequestId) {
        self.queue(Request::Read(request));
    }

    fn write(&self, request: ConfigRequestId, edit: ConfigEdit, expected: Fingerprint) {
        self.queue(Request::Write(request, edit, expected));
    }

    fn check_command(&self, request: ConfigRequestId, command: String) {
        self.queue(Request::Check(request, command));
    }
}

/// Logs that the port's thread did not start, when `spawned` failed.
fn log_unstarted(spawned: io::Result<()>) {
    if let Err(error) = spawned {
        tracing::error!(%error, "the config file's thread did not start");
    }
}

/// The answer to `request` when the port's thread is gone.
fn unanswered(request: Request) -> ConfigEvent {
    match request {
        Request::Read(request) => ConfigEvent::Read {
            request,
            outcome: Err(ConfigFileError::Io(GONE.to_owned())),
        },
        Request::Write(request, _, _) => ConfigEvent::Refused {
            request,
            reason: WriteRefusal::Io(GONE.to_owned()),
        },
        Request::Check(request, command) => ConfigEvent::CommandChecked {
            request,
            command,
            found: false,
        },
    }
}

/// The port's thread: answers the queued requests one at a time.
struct Worker {
    setup: ConfigSetup,
    events: UnboundedSender<ConfigEvent>,
}

impl Worker {
    /// Answers every request `queued` brings until the port is dropped.
    fn run(&self, queued: &Receiver<Request>) {
        for request in queued {
            let event = match request {
                Request::Read(request) => ConfigEvent::Read {
                    request,
                    outcome: self.read(),
                },
                Request::Write(request, edit, expected) => match self.write(&edit, expected) {
                    Ok(snapshot) => ConfigEvent::Written { request, snapshot },
                    Err(reason) => ConfigEvent::Refused { request, reason },
                },
                Request::Check(request, command) => ConfigEvent::CommandChecked {
                    found: self.check(&command),
                    request,
                    command,
                },
            };
            // A receiver that is gone wants no more outcomes.
            let _ = self.events.unbounded_send(event);
        }
    }

    /// The snapshot of the file, handing the runtime its backends when it applies.
    fn read(&self) -> Result<ConfigSnapshot, ConfigFileError> {
        let text =
            read_text(&self.setup.path).map_err(|error| ConfigFileError::Io(error.to_string()))?;
        let read = self.snapshot(text.as_deref())?;
        if read.applied.is_ok() {
            self.reconfigure(text.as_deref());
        }
        Ok(read)
    }

    /// Applies `edit` to the file while it has the `expected` fingerprint, as the module
    /// describes, and answers the new snapshot.
    fn write(
        &self,
        edit: &ConfigEdit,
        expected: Fingerprint,
    ) -> Result<ConfigSnapshot, WriteRefusal> {
        let path = &self.setup.path;
        let current = read_text(path).map_err(|error| WriteRefusal::Io(error.to_string()))?;
        if fingerprint(current.as_deref().map(str::as_bytes)) != expected {
            return Err(WriteRefusal::Conflict);
        }
        let was_valid = self
            .snapshot(current.as_deref())
            .is_ok_and(|old| old.applied.is_ok());
        let text = apply_edit(current.as_deref().unwrap_or_default(), edit)
            .map_err(|error| WriteRefusal::Invalid(error.to_string()))?;
        let written = self
            .snapshot(Some(&text))
            .map_err(|error| WriteRefusal::Invalid(error.to_string()))?;
        if let (true, Err(problem)) = (was_valid, &written.applied) {
            return Err(WriteRefusal::Invalid(problem.message.clone()));
        }
        write_durably(path, text.as_bytes())
            .map_err(|error| WriteRefusal::Io(error.to_string()))?;
        if written.applied.is_ok() {
            self.reconfigure(Some(&text));
        }
        Ok(written)
    }

    /// Whether the adapter `command` can be started.
    fn check(&self, command: &str) -> bool {
        let entry = BackendConfig {
            command: PathBuf::from(command),
            args: Vec::new(),
            env: BTreeMap::new(),
            thinking: ThinkingDisplay::default(),
        };
        self.found(&entry)
    }

    /// Whether the adapter command of `entry` can be started on the process environment.
    fn found(&self, entry: &BackendConfig) -> bool {
        let lookup = process_lookup(&self.setup.env.wait());
        command_found(entry, &lookup, self.setup.bundle.as_ref())
    }

    /// The snapshot of the file with the text `text`.
    fn snapshot(&self, text: Option<&str>) -> Result<ConfigSnapshot, ConfigFileError> {
        snapshot(&self.setup.path, text, &|entry| self.found(entry))
    }

    /// Hands the runtime the backends of the file with the text `text`, which applies.
    fn reconfigure(&self, text: Option<&str>) {
        let Some(reconfigurer) = &self.setup.reconfigurer else {
            return;
        };
        let config = text.map_or_else(
            || Ok(Config::builtin()),
            |text| parse(text, &self.setup.path),
        );
        if let Ok(config) = config {
            let base = self.setup.env.wait();
            reconfigurer.reconfigure(resolution(
                &config,
                &base,
                self.setup.bundle.as_ref(),
                &self.setup.launch,
            ));
        }
    }
}

/// The text of the file at `path`, `None` when it does not exist; a file that is not UTF-8
/// fails with the conversion's own message.
pub(crate) fn read_text(path: &Path) -> io::Result<Option<String>> {
    match std::fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests;
