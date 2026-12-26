//! The laptop's side: it uses another machine, a host, through the same ports as this computer.
//!
//! [`RemoteHost`] connects to one host on a thread of its own and turns each command of the
//! [`Backend`], [`Git`] and [`Files`] ports into a message for that thread to send. What the host
//! sends back goes into the [`Sinks`], the channels the adapters of this computer feed too, its
//! paths on the host.
//!
//! No method waits. What can be decided at once is: a path on another machine, a host that is
//! not connected and a session that is not live are refused without a message. Everything else
//! ends with exactly one event, also when the message cannot be sent and when the connection is
//! lost. What is open is kept in one [`HostState`], which the methods and the thread share. It is
//! changed before anybody is told, and its lock is never held while anybody is told something.
//!
//! The picture of a [`read_image`](RemoteHost::read_image) is no event, since the app did not ask
//! for it. Whoever did is told instead, also exactly once.
//!
//! The connection is made once. After its loss, which comes last of all as a
//! [`HostEvent::Lost`], every command is refused, and nothing connects again.

mod connection;
mod ended;
mod session;
mod state;
#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use futures::channel::mpsc::UnboundedSender as Sink;
use partitur_core::{
    Backend, BackendError, BackendEvent, BackendId, BackendSessionId, ConfigId, ConfigValueId,
    Files, FilesError, FilesEvent, FilesQuery, FilesRequestId, Git, GitError, GitEvent, GitQuery,
    GitRequestId, GitStep, HostEvent, HostId, HostLinkId, HtmlOffer, Listening, Machine,
    MachinePath, NetAddress, NotConnected, PermissionId, PermissionOptionId, PictureBytes,
    PromptContent, RequestId, SessionId, SessionSetup, ToolCall, ToolNotes, Version, WrongMachine,
};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::address::{Dialer, Resolver, system_resolver};
use crate::answer::{files_failed, files_refused};
use crate::endpoint::{ConnectError, client_tls, laptop_config};
use crate::identity::{Certificate, Identity};
use crate::message::{OpeningId, SessionCommand, ToHost};
use connection::Connector;
use state::{GitAsk, HostState, PictureReader};

/// How long connecting may take: the look-up of the name, all addresses it leads to, the hello and
/// the host's facts. QUIC itself gives up a silent address only after its idle limit.
const CONNECT_LIMIT: Duration = Duration::from_secs(10);

/// The channels the local adapters feed too.
#[derive(Debug, Clone)]
pub struct Sinks {
    /// What a backend reports.
    pub backend: Sink<BackendEvent>,
    /// What git answers.
    pub git: Sink<GitEvent>,
    /// What the files port answers.
    pub files: Sink<FilesEvent>,
    /// The tool calls that wait for the app's answer.
    pub calls: Sink<ToolCall>,
    /// What is heard of the hosts.
    pub hosts: Sink<HostEvent>,
}

/// Where a host is reached, and how each side knows the other.
#[derive(Debug, Clone)]
pub struct HostAddress {
    /// The host's name.
    pub host: HostId,
    /// The number of the connection, which its events carry.
    pub link: HostLinkId,
    /// Where it is reached. The connection's thread looks it up, and the user is shown it as typed.
    pub address: NetAddress,
    /// The certificate it was paired with. A host that shows another one is refused.
    pub certificate: Certificate,
    /// Who this computer is. The host knows it by the certificate.
    pub identity: Arc<Identity>,
}

/// What the thread of a connection is told to do.
#[derive(Debug)]
enum Order {
    /// Send a request of git or of the files.
    Request(ToHost),
    /// Send `command` on the stream of `session`.
    Session {
        session: SessionId,
        command: SessionCommand,
    },
    /// The notes of the sessions' tools changed.
    NotesChanged,
    /// The app renders pages from now on.
    HtmlOffered,
    /// End the connection.
    Stop,
}

/// What is known of the host, shared by the ports, the thread and the replies to tool calls.
type SharedState = Arc<Mutex<HostState>>;

/// The state, also after a holder panicked: each change of it is whole before it could.
fn locked(state: &Mutex<HostState>) -> MutexGuard<'_, HostState> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Another machine, used through the ports. Clones share one connection; dropping the last of
/// them closes it and waits, for at most about two seconds, until its thread has ended.
#[derive(Debug, Clone)]
pub struct RemoteHost(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    /// The host as the machine its paths are on.
    machine: Machine,
    host: HostId,
    state: SharedState,
    orders: mpsc::UnboundedSender<Order>,
    /// Takes the answers to requests of the files that are refused at once.
    files: Sink<FilesEvent>,
    thread: Option<JoinHandle<()>>,
    /// To the notes and the offer of pages, until the host is dropped.
    _listening: [Listening; 2],
}

impl RemoteHost {
    /// Connects in the background; the outcome is a [`HostEvent`]. The host is told the `notes`
    /// of its own sessions and that `html` is offered, now and whenever either changes.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectError::Certificate`] when this computer's certificate cannot be used, and
    /// [`ConnectError::Runtime`] and [`ConnectError::Spawn`] when the connection's runtime or
    /// thread cannot be started.
    pub fn connect(
        to: HostAddress,
        version: Version,
        notes: ToolNotes,
        html: HtmlOffer,
        sinks: Sinks,
    ) -> Result<Self, ConnectError> {
        let resolver = system_resolver();
        Self::connect_within(to, version, notes, html, sinks, CONNECT_LIMIT, resolver)
    }

    /// [`connect`](Self::connect) with another limit on how long that may take, and another
    /// resolver.
    fn connect_within(
        to: HostAddress,
        version: Version,
        notes: ToolNotes,
        html: HtmlOffer,
        sinks: Sinks,
        limit: Duration,
        resolver: Resolver,
    ) -> Result<Self, ConnectError> {
        let HostAddress {
            host,
            link,
            address,
            certificate,
            identity,
        } = to;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(ConnectError::Runtime)?;
        let config = laptop_config(client_tls(&certificate, &identity)?)?;
        let deadline = Instant::now() + limit;
        let dialer = Dialer::new(address.clone(), resolver, config, deadline);
        let (orders, given) = mpsc::unbounded_channel();
        // What outlasts the connection holds no sender that would keep the channel open.
        let weak = orders.downgrade();
        let listening = [
            notes.on_change(tells(&weak, || Order::NotesChanged)),
            html.on_change(tells(&weak, || Order::HtmlOffered)),
        ];
        let state = Arc::new(Mutex::new(HostState::new(host.clone())));
        let machine = Machine::Host(host.clone());
        let files = sinks.files.clone();
        let name = format!("remote-{host}");
        let connector = Connector {
            host: host.clone(),
            link,
            machine: machine.clone(),
            address,
            version,
            deadline,
            notes,
            html,
            sinks,
            state: Arc::clone(&state),
            orders: weak,
        };
        let thread = std::thread::Builder::new()
            .name(name)
            .spawn(move || {
                runtime.block_on(connector.run(dialer, given));
                // Dropping it would wait for a look-up that is still under way.
                runtime.shutdown_background();
            })
            .map_err(ConnectError::Spawn)?;
        Ok(Self(Arc::new(Inner {
            machine,
            host,
            state,
            orders,
            files,
            thread: Some(thread),
            _listening: listening,
        })))
    }

    /// The host this is.
    #[must_use]
    pub fn host(&self) -> &HostId {
        &self.0.host
    }

    /// Checks that each of `paths` is on this host.
    fn check<'a>(
        &self,
        paths: impl IntoIterator<Item = &'a MachinePath>,
    ) -> Result<(), WrongMachine> {
        let machine = &self.0.machine;
        let foreign = paths.into_iter().find(|path| path.machine() != machine);
        foreign.map_or(Ok(()), |path| {
            Err(WrongMachine {
                path: path.clone(),
                asked: machine.clone(),
            })
        })
    }

    /// The state of the host while it is connected. What is ordered before the guard is dropped
    /// is ordered before the connection is taken for lost, and in the order of the state's
    /// changes.
    fn connected(&self) -> Result<MutexGuard<'_, HostState>, NotConnected> {
        let state = locked(&self.0.state);
        if state.is_connected() {
            Ok(state)
        } else {
            Err(NotConnected(self.0.host.clone()))
        }
    }

    /// Hands `order` to the connection's thread. That only wakes the thread, so the state may be
    /// locked meanwhile.
    fn order(&self, order: Order) {
        // Without the thread the host is lost, and what was open is answered.
        let _ = self.0.orders.send(order);
    }

    /// Opens `session` in `cwd` with the command that `command` makes for the new opening.
    fn open(
        &self,
        request: RequestId,
        session: SessionId,
        cwd: &MachinePath,
        command: impl FnOnce(OpeningId) -> SessionCommand,
    ) -> Result<(), BackendError> {
        self.check([cwd])?;
        let mut state = self.connected()?;
        // The app may open a session again without closing it. The host is told to, so that
        // nothing the old agent still says comes after the new opening's mark.
        self.close(&mut state, &session);
        let command = command(state.open(&session, request));
        self.order(Order::Session { session, command });
        Ok(())
    }

    /// Closes the opening `session` has, if it has one.
    fn close(&self, state: &mut HostState, session: &SessionId) {
        if state.close(session) {
            self.order(Order::Session {
                session: session.clone(),
                command: SessionCommand::Close,
            });
        }
    }

    /// Sends `command` to `session`, which has to be live.
    fn command(&self, session: SessionId, command: SessionCommand) -> Result<(), BackendError> {
        let state = self.connected()?;
        if !state.is_live(&session) {
            return Err(BackendError::UnknownSession(session));
        }
        self.order(Order::Session { session, command });
        Ok(())
    }

    /// Asks the host `queries` of the files.
    fn ask_files(
        &self,
        request: FilesRequestId,
        queries: Vec<FilesQuery>,
    ) -> Result<(), FilesError> {
        self.check(queries.iter().flat_map(FilesQuery::paths))?;
        let mut state = self.connected()?;
        state.asked_files(request, queries.clone());
        self.order(Order::Request(ToHost::Files { request, queries }));
        Ok(())
    }

    /// Asks the host for the picture `source`, as [`FilesQuery::ReadImage`] does. The app is told
    /// nothing. `then` gets the picture, or why there is none, exactly once: before this returns
    /// when the host cannot be asked, else on the connection's thread, and before the
    /// [`HostEvent::Lost`] of a connection that is lost meanwhile.
    ///
    /// `then` must not hold a [`RemoteHost`]: dropping the last one waits for the thread that
    /// `then` runs on.
    pub(crate) fn read_image(
        &self,
        request: FilesRequestId,
        source: MachinePath,
        then: impl FnOnce(Result<PictureBytes, FilesError>) + Send + 'static,
    ) {
        let checked = self.check([&source]).map_err(FilesError::from);
        match checked.and_then(|()| Ok(self.connected()?)) {
            Ok(mut state) => {
                let queries = vec![FilesQuery::ReadImage(source)];
                state.asked_files(request, queries.clone());
                state.reads_for(request, PictureReader::new(then));
                self.order(Order::Request(ToHost::Files { request, queries }));
            }
            Err(error) => then(Err(error)),
        }
    }
}

/// A listener that hands the order `order` makes to the thread of a connection, as long as there
/// is one.
fn tells(
    orders: &mpsc::WeakUnboundedSender<Order>,
    order: fn() -> Order,
) -> impl Fn() + Send + Sync + 'static {
    let orders = orders.clone();
    move || {
        if let Some(orders) = orders.upgrade() {
            // The thread may have ended already, and then nobody is left to tell.
            let _ = orders.send(order());
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        // It fails when the thread has ended already.
        let _ = self.orders.send(Order::Stop);
        if let Some(thread) = self.thread.take() {
            // A thread that panicked holds no connection any more all the same.
            let _ = thread.join();
        }
    }
}

impl Backend for RemoteHost {
    fn new_session(
        &self,
        request: RequestId,
        session: SessionId,
        backend: &BackendId,
        cwd: &MachinePath,
        setup: SessionSetup,
    ) -> Result<(), BackendError> {
        self.open(request, session, cwd, |opening| SessionCommand::New {
            opening,
            request,
            backend: backend.clone(),
            cwd: cwd.clone(),
            setup,
        })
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
        self.open(request, session, cwd, |opening| SessionCommand::Load {
            opening,
            request,
            backend: backend.clone(),
            backend_session: backend_session.clone(),
            cwd: cwd.clone(),
            setup,
        })
    }

    fn prompt(&self, session: SessionId, content: Vec<PromptContent>) -> Result<(), BackendError> {
        self.command(session, SessionCommand::Prompt(content))
    }

    fn cancel(&self, session: SessionId) -> Result<(), BackendError> {
        self.command(session, SessionCommand::Cancel)
    }

    fn close_session(&self, session: SessionId) -> Result<(), BackendError> {
        let mut state = self.connected()?;
        self.close(&mut state, &session);
        Ok(())
    }

    fn set_config(
        &self,
        session: SessionId,
        option: &ConfigId,
        value: &ConfigValueId,
    ) -> Result<(), BackendError> {
        let (option, value) = (option.clone(), value.clone());
        self.command(session, SessionCommand::SetConfig { option, value })
    }

    fn respond_permission(
        &self,
        session: SessionId,
        permission: PermissionId,
        option: Option<PermissionOptionId>,
    ) -> Result<(), BackendError> {
        self.command(
            session,
            SessionCommand::RespondPermission { permission, option },
        )
    }
}

impl Git for RemoteHost {
    fn query(&self, request: GitRequestId, queries: Vec<GitQuery>) -> Result<(), GitError> {
        self.check(queries.iter().map(GitQuery::folder))?;
        let mut state = self.connected()?;
        state.asked_git(request, GitAsk::Query(queries.clone()));
        self.order(Order::Request(ToHost::GitQuery { request, queries }));
        Ok(())
    }

    fn run(&self, request: GitRequestId, steps: Vec<GitStep>) -> Result<(), GitError> {
        self.check(steps.iter().flat_map(GitStep::paths))?;
        let mut state = self.connected()?;
        state.asked_git(request, GitAsk::Run);
        self.order(Order::Request(ToHost::GitRun { request, steps }));
        Ok(())
    }
}

impl Files for RemoteHost {
    fn query(&self, request: FilesRequestId, queries: Vec<FilesQuery>) {
        let count = queries.len();
        let refused = files_refused(request, &queries).or_else(|| {
            let error = self.ask_files(request, queries).err()?;
            Some(files_failed(request, count, &error))
        });
        if let Some(refused) = refused {
            // Without a receiver the app is gone.
            let _ = self.0.files.unbounded_send(refused);
        }
    }
}
