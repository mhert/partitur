//! One set of ports over this computer and any number of hosts.
//!
//! [`route`] puts the adapters of this computer and the hosts behind one [`Backend`], one [`Git`]
//! and one [`Files`], and each request goes to the machine it is for. That is the
//! machine of its first path, and this computer for a request without a path. The adapter it goes
//! to refuses it when another of its paths is elsewhere, so nothing is checked here. A request
//! for a host that is not among them is refused as [`NotConnected`].
//!
//! A command to a session names no path. It goes to the machine whose port accepted the
//! session's last opening, which is forgotten when the session is closed. A session of which no
//! opening is known goes to this computer's backend, which says that it is unknown.
//!
//! What the client keeps itself stays here: a project's settings, whose query has no path, and
//! the pictures of its sessions. A [`FilesQuery::StoreImage`] therefore never goes to a host,
//! though its source may be on one. A [`FilesQuery::KeepImage`] of a picture on a host is carried
//! out in two steps: the host reads the picture, and this computer stores it, with the app's own
//! request. The app hears only of the end: of the stored picture, or of why it could not be read.
//!
//! Which hosts there are changes while the app runs, by the commands of the fourth port, the
//! [`HostLinks`]. No method waits, also not for a host that is being dropped: see
//! [`host_set`](crate::host_set).

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures::channel::mpsc::UnboundedSender as Sink;
use partitur_core::{
    Backend, BackendError, BackendId, BackendSessionId, ConfigId, ConfigValueId, Files, FilesError,
    FilesEvent, FilesQuery, FilesRequestId, Git, GitError, GitQuery, GitRequestId, GitStep,
    HostLinks, Machine, MachinePath, PermissionId, PermissionOptionId, PictureBytes, PromptContent,
    RequestId, SessionId, SessionSetup,
};

use crate::answer::files_failed;
use crate::client::{RemoteHost, Sinks};
use crate::endpoint::ConnectError;
use crate::host_set::{Hosts, Linking, Links};

/// The adapters of this computer.
pub struct LocalPorts {
    /// Runs the agents here.
    pub backend: Box<dyn Backend>,
    /// Runs git here.
    pub git: Box<dyn Git>,
    /// Reads the files here, and keeps the settings and the pictures.
    pub files: Box<dyn Files>,
}

/// The ports over all machines. Dropping `links` drops the hosts, which waits until each connection
/// has ended. The other three find no host from then on.
pub struct Routed {
    /// Runs each agent on the machine of its session's folder.
    pub backend: Box<dyn Backend>,
    /// Runs git on the machine of the repository.
    pub git: Box<dyn Git>,
    /// Reads each file on its machine.
    pub files: Box<dyn Files>,
    /// Says which hosts there are. There is none at first.
    pub links: Box<dyn HostLinks>,
}

/// The ports over this computer, whose adapters are `local`, and the hosts, which are connected
/// with `linking`. What the router answers itself goes into `sinks`, which are the ones the
/// adapters and the hosts feed.
///
/// # Errors
///
/// Returns [`ConnectError::Spawn`] when the thread that changes the hosts cannot be started.
pub fn route(local: LocalPorts, linking: Linking, sinks: Sinks) -> Result<Routed, ConnectError> {
    let hosts = Hosts::default();
    let links = Links::start(hosts.clone(), linking, sinks.clone())?;
    Ok(Routed {
        backend: Box::new(RoutedBackend {
            local: local.backend,
            hosts: hosts.clone(),
            sessions: Mutex::default(),
        }),
        git: Box::new(RoutedGit {
            local: local.git,
            hosts: hosts.clone(),
        }),
        files: Box::new(RoutedFiles {
            local: Arc::new(Mutex::new(local.files)),
            hosts,
            answers: sinks.files,
        }),
        links: Box::new(links),
    })
}

/// The machine a request that names `paths` is for.
fn machine_of<'a>(paths: impl IntoIterator<Item = &'a MachinePath>) -> &'a Machine {
    let first = paths.into_iter().next();
    first.map_or(&Machine::Local, MachinePath::machine)
}

/// What `shared` holds, also after a holder panicked: none leaves it half changed.
fn locked<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

struct RoutedBackend {
    local: Box<dyn Backend>,
    hosts: Hosts,
    /// The machine whose port accepted each session's last opening.
    sessions: Mutex<HashMap<SessionId, Machine>>,
}

impl RoutedBackend {
    /// What `run` makes of the backend of `machine`.
    fn on(
        &self,
        machine: &Machine,
        run: impl FnOnce(&dyn Backend) -> Result<(), BackendError>,
    ) -> Result<(), BackendError> {
        match machine {
            Machine::Local => run(&*self.local),
            Machine::Host(host) => self.hosts.with(host, |host| run(host))?,
        }
    }

    /// The machine `session` was opened on.
    fn of(&self, session: &SessionId) -> Machine {
        let machine = locked(&self.sessions).get(session).cloned();
        machine.unwrap_or(Machine::Local)
    }

    /// Remembers that `session` was opened in `cwd`.
    fn opened(&self, session: SessionId, cwd: &MachinePath) {
        locked(&self.sessions).insert(session, cwd.machine().clone());
    }
}

impl Backend for RoutedBackend {
    fn new_session(
        &self,
        request: RequestId,
        session: SessionId,
        backend: &BackendId,
        cwd: &MachinePath,
        setup: SessionSetup,
    ) -> Result<(), BackendError> {
        self.on(cwd.machine(), |port| {
            port.new_session(request, session.clone(), backend, cwd, setup)
        })?;
        self.opened(session, cwd);
        Ok(())
    }

    fn load_session(
        &self,
        request: RequestId,
        session: SessionId,
        backend: &BackendId,
        backend_session: &BackendSessionId,
        cwd: &MachinePath,
        setup: SessionSetup,
    ) -> Result<(), BackendError> {
        self.on(cwd.machine(), |port| {
            let session = session.clone();
            port.load_session(request, session, backend, backend_session, cwd, setup)
        })?;
        self.opened(session, cwd);
        Ok(())
    }

    fn prompt(&self, session: SessionId, content: Vec<PromptContent>) -> Result<(), BackendError> {
        self.on(&self.of(&session), |port| port.prompt(session, content))
    }

    fn cancel(&self, session: SessionId) -> Result<(), BackendError> {
        self.on(&self.of(&session), |port| port.cancel(session))
    }

    fn close_session(&self, session: SessionId) -> Result<(), BackendError> {
        self.on(&self.of(&session), |port| {
            locked(&self.sessions).remove(&session);
            port.close_session(session)
        })
    }

    fn set_config(
        &self,
        session: SessionId,
        option: &ConfigId,
        value: &ConfigValueId,
    ) -> Result<(), BackendError> {
        self.on(&self.of(&session), |port| {
            port.set_config(session, option, value)
        })
    }

    fn respond_permission(
        &self,
        session: SessionId,
        permission: PermissionId,
        option: Option<PermissionOptionId>,
    ) -> Result<(), BackendError> {
        self.on(&self.of(&session), |port| {
            port.respond_permission(session, permission, option)
        })
    }
}

struct RoutedGit {
    local: Box<dyn Git>,
    hosts: Hosts,
}

impl RoutedGit {
    /// What `run` makes of the git of `machine`.
    fn on(
        &self,
        machine: &Machine,
        run: impl FnOnce(&dyn Git) -> Result<(), GitError>,
    ) -> Result<(), GitError> {
        match machine {
            Machine::Local => run(&*self.local),
            Machine::Host(host) => self.hosts.with(host, |host| run(host))?,
        }
    }
}

impl Git for RoutedGit {
    fn query(&self, request: GitRequestId, queries: Vec<GitQuery>) -> Result<(), GitError> {
        let machine = machine_of(queries.iter().map(GitQuery::folder)).clone();
        self.on(&machine, |port| port.query(request, queries))
    }

    fn run(&self, request: GitRequestId, steps: Vec<GitStep>) -> Result<(), GitError> {
        let machine = machine_of(steps.iter().flat_map(GitStep::paths)).clone();
        self.on(&machine, |port| port.run(request, steps))
    }
}

/// The files of this computer, shared with the pictures that are being read on a host.
type LocalFiles = Arc<Mutex<Box<dyn Files>>>;

struct RoutedFiles {
    local: LocalFiles,
    hosts: Hosts,
    /// Takes the answers to requests that reach no port.
    answers: Sink<FilesEvent>,
}

impl RoutedFiles {
    /// Lets `host` read the picture `source` and this computer store it in `dir`, both with
    /// `request`.
    fn keep_image(
        &self,
        host: &RemoteHost,
        request: FilesRequestId,
        source: MachinePath,
        dir: PathBuf,
    ) {
        let (local, answers) = (Arc::clone(&self.local), self.answers.clone());
        let name = source.clone();
        // It may run on the host's own thread, so it must not hold the host: the last hold on a
        // host waits for that thread.
        let store = move |read: Result<PictureBytes, FilesError>| match read {
            Ok(picture) => {
                let store = FilesQuery::StoreImage {
                    source: name,
                    dir,
                    picture,
                };
                locked(&local).query(request, vec![store]);
            }
            Err(error) => fail(&answers, request, 1, &error),
        };
        host.read_image(request, source, store);
    }
}

/// Answers each of the `count` queries of `request` with `error`.
fn fail(answers: &Sink<FilesEvent>, request: FilesRequestId, count: usize, error: &FilesError) {
    // Without a receiver the app is gone.
    let _ = answers.unbounded_send(files_failed(request, count, error));
}

impl Files for RoutedFiles {
    fn query(&self, request: FilesRequestId, queries: Vec<FilesQuery>) {
        let stores = |query: &FilesQuery| matches!(query, FilesQuery::StoreImage { .. });
        let machine = if queries.iter().any(stores) {
            &Machine::Local
        } else {
            machine_of(queries.iter().flat_map(FilesQuery::paths))
        };
        let name = match machine {
            Machine::Local => return locked(&self.local).query(request, queries),
            Machine::Host(name) => name.clone(),
        };
        let count = queries.len();
        let asked = self.hosts.with(&name, |host| match queries.as_slice() {
            [FilesQuery::KeepImage { source, dir }] => {
                self.keep_image(host, request, source.clone(), dir.clone());
            }
            _ => Files::query(host, request, queries),
        });
        if let Err(error) = asked {
            fail(&self.answers, request, count, &error.into());
        }
    }
}
