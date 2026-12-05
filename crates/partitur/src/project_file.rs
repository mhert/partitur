//! The [`ProjectSettingsFile`] port on each project's `settings.toml` on the local disk.
//!
//! [`DiskProjectSettingsFile`] answers its requests on one thread of its own, one at a time and
//! in the order they were queued, so a write never races a read and the window never waits on
//! the disk.
//!
//! A read answers the file's snapshot, or why it could not be read, and names the file's path
//! either way; a file that does not exist is the defaults, and the read does not create it. A write applies its edit to the file's text only while the file
//! still has the fingerprint the caller expected, keeping the user's comments and formatting;
//! a file that does not exist starts from the template. It is refused when the edit would turn
//! a valid file invalid or leave text that is not TOML; an invalid file may be written while it
//! stays invalid, so that it can be fixed one value at a time. The new text replaces the file
//! durably, creating its folder when it is missing; a file that is a symbolic link stays one,
//! the file it points to is replaced, and the file keeps its permissions.
//!
//! Dropping the port ends its thread once the queued requests are answered. A port whose
//! thread is gone answers every request at once: a read and a write with an I/O error.

mod edit;
mod snapshot;

use std::io;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use partitur_core::{
    ConfigFileError, ConfigRequestId, Fingerprint, ProjectEdit, ProjectId, ProjectSettingsEvent,
    ProjectSettingsFile, ProjectSnapshot, WriteRefusal,
};
use partitur_store::{SETTINGS_TEMPLATE, StatePaths, write_durably};

use crate::config::fingerprint;
use crate::config_file::read_text;
use edit::apply_project_edit;
pub use snapshot::project_snapshot;

/// The name of the port's thread.
const THREAD_NAME: &str = "project-settings";

/// The message of every answer a port without its thread gives.
const GONE: &str = "the project settings' thread is not running";

/// A request queued for the port's thread.
#[derive(Debug)]
enum Request {
    /// A [`ProjectSettingsFile::read`].
    Read(ConfigRequestId, ProjectId),
    /// A [`ProjectSettingsFile::write`].
    Write(ConfigRequestId, ProjectId, ProjectEdit, Fingerprint),
}

/// The [`ProjectSettingsFile`] port, reading and writing `settings.toml` on a thread of its
/// own.
#[derive(Debug)]
pub struct DiskProjectSettingsFile {
    /// The data folder, which names each project's file, also for a port whose thread is
    /// gone.
    paths: StatePaths,
    requests: Sender<Request>,
    events: UnboundedSender<ProjectSettingsEvent>,
}

impl DiskProjectSettingsFile {
    /// Starts the port's thread on the data folder `paths` names; every outcome arrives on the
    /// returned receiver. A thread that cannot be started is logged, and the port then answers
    /// as one whose thread is gone.
    pub fn start(paths: StatePaths) -> (Self, UnboundedReceiver<ProjectSettingsEvent>) {
        let (events, receiver) = unbounded();
        let (requests, queued) = mpsc::channel();
        let worker = Worker {
            paths: paths.clone(),
            events: events.clone(),
        };
        let spawned = std::thread::Builder::new()
            .name(THREAD_NAME.to_owned())
            .spawn(move || worker.run(&queued));
        log_unstarted(spawned.map(drop));
        (
            Self {
                paths,
                requests,
                events,
            },
            receiver,
        )
    }

    /// Queues `request` for the thread, or answers it at once when the thread is gone.
    fn queue(&self, request: Request) {
        if let Err(mpsc::SendError(request)) = self.requests.send(request) {
            // A receiver that is gone wants no more outcomes.
            let _ = self.events.unbounded_send(unanswered(&self.paths, request));
        }
    }
}

impl ProjectSettingsFile for DiskProjectSettingsFile {
    fn read(&self, request: ConfigRequestId, project: ProjectId) {
        self.queue(Request::Read(request, project));
    }

    fn write(
        &self,
        request: ConfigRequestId,
        project: ProjectId,
        edit: ProjectEdit,
        expected: Fingerprint,
    ) {
        self.queue(Request::Write(request, project, edit, expected));
    }
}

/// Logs that the port's thread did not start, when `spawned` failed.
fn log_unstarted(spawned: io::Result<()>) {
    if let Err(error) = spawned {
        tracing::error!(%error, "the project settings' thread did not start");
    }
}

/// The answer to `request` when the port's thread is gone; a read still names the file the
/// data folder `paths` gives.
fn unanswered(paths: &StatePaths, request: Request) -> ProjectSettingsEvent {
    match request {
        Request::Read(request, project) => ProjectSettingsEvent::Read {
            request,
            path: paths.settings_file(&project),
            project,
            outcome: Err(ConfigFileError::Io(GONE.to_owned())),
        },
        Request::Write(request, project, _, _) => ProjectSettingsEvent::Refused {
            request,
            project,
            reason: WriteRefusal::Io(GONE.to_owned()),
        },
    }
}

/// The port's thread: answers the queued requests one at a time.
struct Worker {
    paths: StatePaths,
    events: UnboundedSender<ProjectSettingsEvent>,
}

impl Worker {
    /// Answers every request `queued` brings until the port is dropped.
    fn run(&self, queued: &Receiver<Request>) {
        for request in queued {
            let event = match request {
                Request::Read(request, project) => {
                    let path = self.paths.settings_file(&project);
                    ProjectSettingsEvent::Read {
                        request,
                        outcome: read(&project, &path),
                        project,
                        path,
                    }
                }
                Request::Write(request, project, edit, expected) => {
                    match self.write(&project, &edit, expected) {
                        Ok(snapshot) => ProjectSettingsEvent::Written { request, snapshot },
                        Err(reason) => ProjectSettingsEvent::Refused {
                            request,
                            project,
                            reason,
                        },
                    }
                }
            };
            // A receiver that is gone wants no more outcomes.
            let _ = self.events.unbounded_send(event);
        }
    }

    /// Applies `edit` to the settings file of `project` while it has the `expected`
    /// fingerprint, as the module describes, and answers the new snapshot.
    fn write(
        &self,
        project: &ProjectId,
        edit: &ProjectEdit,
        expected: Fingerprint,
    ) -> Result<ProjectSnapshot, WriteRefusal> {
        let path = self.paths.settings_file(project);
        let current = read_text(&path).map_err(|error| WriteRefusal::Io(error.to_string()))?;
        if fingerprint(current.as_deref().map(str::as_bytes)) != expected {
            return Err(WriteRefusal::Conflict);
        }
        let was_valid = project_snapshot(project, &path, current.as_deref())
            .is_ok_and(|old| old.applied.is_ok());
        let text = apply_project_edit(current.as_deref().unwrap_or(SETTINGS_TEMPLATE), edit)
            .map_err(|error| WriteRefusal::Invalid(error.to_string()))?;
        let written = project_snapshot(project, &path, Some(&text))
            .map_err(|error| WriteRefusal::Invalid(error.to_string()))?;
        if let (true, Err(problem)) = (was_valid, &written.applied) {
            return Err(WriteRefusal::Invalid(problem.message.clone()));
        }
        write_durably(&path, text.as_bytes())
            .map_err(|error| WriteRefusal::Io(error.to_string()))?;
        Ok(written)
    }
}

/// The snapshot of the settings file of `project` at `path`; the file is not created.
fn read(project: &ProjectId, path: &Path) -> Result<ProjectSnapshot, ConfigFileError> {
    let text = read_text(path).map_err(|error| ConfigFileError::Io(error.to_string()))?;
    project_snapshot(project, path, text.as_deref())
}

#[cfg(test)]
mod tests;
