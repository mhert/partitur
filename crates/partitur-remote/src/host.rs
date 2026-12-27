//! The host's side: it serves this machine's agents, git and files to the laptops that were paired
//! with it.
//!
//! [`Server`] listens on a thread of its own. Who is there is checked in the TLS handshake, and once
//! more before the host says anything: while a code is valid, a laptop that is not paired gets
//! through the handshake too, and can do nothing but [pair](pairing). Asked for anything else, the
//! host says nothing but [`NOT_PAIRED`]. A laptop that is not paired any more loses its connection
//! at once, whatever it is doing.
//!
//! A connection is arriving until its laptop is greeted, and one to pair over until it ends. Only a
//! few may arrive at the same time, and fewer still [from one sender](arriving). Each has a limited
//! time for it and may send little meanwhile, and none is begun before the sender has shown that its
//! address is its own. So whoever is not paired costs those who are connected nothing, and needs
//! several addresses to keep others from arriving.
//!
//! Each laptop that was greeted gets a set of
//! adapters of its own, [`HostPorts`], so two laptops see nothing of each other. The control
//! stream brings the requests of git and of the files, whose answers each go out on a new
//! stream, and every session has a stream that brings its commands and takes its reports, for as
//! long as the connection lasts.
//!
//! One task per connection runs the commands and hands on what the adapters report. It never
//! waits for the laptop: each stream is read by a task of its own, which passes on whole
//! messages, and written by another. A session's stream goes before the answers, so a permission
//! request passes a large diff. Before a session is opened, all that waits of the adapters'
//! events and calls is handed on, so none of it is taken for a part of the new opening.
//!
//! When the connection ends, for whatever reason, its tasks are ended first and then its
//! adapters are dropped, which ends the agents, and after them what the ports [keep](HostPorts::keep)
//! for the connection. Nothing is kept for a laptop that comes back.

mod arriving;
mod ended;
mod pairing;
mod session;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::convert::Infallible;
use std::error::Error;
use std::net::SocketAddr;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use partitur_core::{
    Backend, BackendEvent, Files, FilesEvent, Git, GitEvent, HostFacts, HtmlOffer, SessionId,
    ToolCall, ToolNotes, Version,
};
use quinn::{Connection, Endpoint, Incoming, RecvStream, SendStream};
use serde::de::DeserializeOwned;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{self, JoinSet, spawn_blocking};
use tokio::time::{Instant, timeout, timeout_at};

use crate::access::Access;
use crate::answer;
use crate::endpoint::{
    CLOSING_LIMIT, CONNECTION_WINDOW, NOT_PAIRED, Protocol, ServeError, peer_certificate,
    server_endpoint,
};
use crate::frame::{FrameError, MAX_ANSWER_TO, MAX_FACTS, MAX_MESSAGE, encode, read};
use crate::hello::greet;
use crate::identity::{Certificate, Identity};
use crate::message::{Answer, Facts, Lane, SessionCommand, SessionReport, ToHost, session_of};
use arriving::{Place, Places};
use ended::Ended;
pub use pairing::{PairingRecords, RecordsError};
use session::HostedSession;

/// The name of the thread the connections are served on.
const THREAD_NAME: &str = "remote-host";

/// How often the calls that wait for the laptop are asked whether their agent still waits.
const CALLS_CHECKED_EVERY: Duration = Duration::from_millis(250);

/// How many messages of the laptop may wait to be run before its streams are read no further.
const UNREAD_MESSAGES: usize = 64;

/// The priority of a session's stream. An answer's stream has quinn's default, 0.
const SESSION_PRIORITY: i32 = 1;

/// The adapters that serve one connection, made when it is greeted and dropped when it ends.
pub struct HostPorts {
    /// Runs the agents. Dropping it ends them.
    pub backend: Box<dyn Backend>,
    /// Runs git.
    pub git: Box<dyn Git>,
    /// Reads the files.
    pub files: Box<dyn Files>,
    /// The notes of the sessions' proposal tools, which the laptop writes.
    pub notes: ToolNotes,
    /// Whether agents are offered to show a page, which the laptop decides.
    pub html: HtmlOffer,
    /// What the laptop is told of this machine.
    pub facts: HostFacts,
    /// What the backend reports, and the tools that were answered here.
    pub backend_events: UnboundedReceiver<BackendEvent>,
    /// What git answers.
    pub git_events: UnboundedReceiver<GitEvent>,
    /// What the files port answers.
    pub files_events: UnboundedReceiver<FilesEvent>,
    /// The tool calls that wait for the laptop's answer.
    pub tool_calls: UnboundedReceiver<ToolCall>,
    /// Whatever has to last as long as the connection. The last field, so it is dropped after the
    /// adapters, and so after the agents have ended.
    pub keep: Box<dyn Send>,
}

/// What a host listens with.
pub struct Hosting {
    /// Where it listens: one address of this computer, or `0.0.0.0` or `[::]` for every one.
    pub listen: SocketAddr,
    /// Who it is. The laptops know it by the certificate.
    pub identity: Identity,
    /// Whom it lets in. What changes there applies at once, also to who is connected.
    pub access: Access,
    /// Keeps whom it was paired with. Has to let `access` learn them.
    pub records: Arc<dyn PairingRecords>,
    /// The version of Partitur it runs, which its laptops have to run too.
    pub version: Version,
}

/// What bounds a connection.
#[derive(Debug, Clone, Copy)]
struct Limits {
    /// How long a laptop has until its hello is done, or its part of a pairing, the handshake
    /// included.
    hello: Duration,
    /// How many laptops may be on their way to that at the same time.
    arriving: usize,
    /// How many of them may come from one sender.
    of_one_sender: usize,
    /// The most bytes an answer of git or of the files may have.
    answer: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            hello: Duration::from_secs(10),
            arriving: 16,
            of_one_sender: 4,
            answer: MAX_MESSAGE,
        }
    }
}

/// What every connection is served with.
struct Host {
    /// The one that this host shows, which the proofs of a pairing are bound to.
    certificate: Certificate,
    version: Version,
    access: Access,
    records: Arc<dyn PairingRecords>,
    limits: Limits,
    /// Makes the adapters of one connection. It may take long.
    ports: Box<dyn Fn() -> Result<HostPorts, Ended> + Send + Sync>,
}

/// The running host's side. Dropping it closes every connection and waits until each has
/// dropped its adapters, and so ended its agents, however long that takes. For the laptops to
/// hear of it, it waits two seconds more at most.
#[derive(Debug)]
pub struct Server {
    address: SocketAddr,
    /// Dropping it tells the thread to stop.
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    /// Listens as `hosting` says. Each connection of a paired laptop is served by adapters of its
    /// own, which `ports` makes on a thread where it may take its time; an error refuses the
    /// connection, and the laptop is told it with its causes.
    ///
    /// # Errors
    ///
    /// Returns [`ServeError::Runtime`] when the runtime cannot be built, [`ServeError::Listen`]
    /// when the address cannot be listened on, [`ServeError::Certificate`] when the certificate
    /// cannot be used, and [`ServeError::Spawn`] when the thread cannot be started.
    pub fn start<E>(
        hosting: Hosting,
        ports: impl Fn() -> Result<HostPorts, E> + Send + Sync + 'static,
    ) -> Result<Self, ServeError>
    where
        E: Error + Send + 'static,
    {
        Self::start_within(hosting, ports, Limits::default())
    }

    /// [`start`](Self::start) with other limits.
    fn start_within<E>(
        hosting: Hosting,
        ports: impl Fn() -> Result<HostPorts, E> + Send + Sync + 'static,
        limits: Limits,
    ) -> Result<Self, ServeError>
    where
        E: Error + Send + 'static,
    {
        let Hosting {
            listen,
            identity,
            access,
            records,
            version,
        } = hosting;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(ServeError::Runtime)?;
        let endpoint = {
            let _runtime = runtime.enter();
            server_endpoint(listen, &identity, access.clone())?
        };
        let address = listen;
        let address = endpoint
            .local_addr()
            .map_err(|error| ServeError::Listen { address, error })?;
        let host = Host {
            certificate: identity.certificate().clone(),
            version,
            access,
            records,
            limits,
            ports: Box::new(move || ports().map_err(|error| Ended::Ports(Box::new(error)))),
        };
        let (stop, stopped) = oneshot::channel();
        let thread = std::thread::Builder::new()
            .name(THREAD_NAME.to_owned())
            .spawn(move || runtime.block_on(accept(endpoint, Arc::new(host), stopped)))
            .map_err(ServeError::Spawn)?;
        Ok(Self {
            address,
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    /// The address it listens on, with the port the system picked when `listen` named none.
    #[must_use]
    pub fn address(&self) -> SocketAddr {
        self.address
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            // A thread that panicked serves nobody any more all the same.
            let _ = thread.join();
        }
    }
}

/// Serves every paired laptop that connects to `endpoint` until `stopped` resolves, and returns once
/// every connection has ended and the laptops had [`CLOSING_LIMIT`] to hear of it.
async fn accept(endpoint: Endpoint, host: Arc<Host>, mut stopped: oneshot::Receiver<()>) {
    let mut connections = JoinSet::new();
    let places = Places::new(host.limits.arriving, host.limits.of_one_sender);
    loop {
        tokio::select! {
            _ = &mut stopped => break,
            Some(incoming) = endpoint.accept() => {
                if let Some((incoming, place)) = admit(incoming, &places) {
                    connections.spawn(serve(incoming, place, Arc::clone(&host)));
                }
            }
            // Only forgets it: a connection logs its own end.
            Some(_) = connections.join_next() => {}
        }
    }
    endpoint.close(0u8.into(), b"the host stopped");
    while connections.join_next().await.is_some() {}
    // Lets the laptops hear of it. One that does not answer is not waited for any longer. Nor is
    // a connection that its first packet closed, which quinn keeps until the idle limit.
    let _ = timeout(CLOSING_LIMIT, endpoint.wait_idle()).await;
}

/// `incoming` and the place among the arriving that it holds. `None` when it was sent back to show
/// that its address is its own, or away because no place is free for its sender.
fn admit(incoming: Incoming, places: &Places) -> Option<(Incoming, Place)> {
    if !incoming.remote_address_validated() {
        // It can always be sent back then.
        let _ = incoming.retry();
        return None;
    }
    let Some(place) = places.take(incoming.remote_address().ip()) else {
        incoming.refuse();
        return None;
    };
    Some((incoming, place))
}

/// Finishes the handshake of one laptop and serves it until its connection ends. It holds its
/// `place` among the arriving until it has said hello, or to the end when it came to pair.
async fn serve(incoming: Incoming, place: Place, host: Arc<Host>) {
    let laptop = incoming.remote_address();
    let deadline = Instant::now() + host.limits.hello;
    let connected = timeout_at(deadline, incoming).await;
    let connection = match connected.map_or(Err(Ended::Silent), |made| made.map_err(Ended::Gone)) {
        Ok(connection) => connection,
        Err(ended) => {
            // Anybody can cause this, so the usual log does not show it.
            tracing::debug!(%laptop, reason = ended.reason(), "a laptop did not connect");
            return;
        }
    };
    match Protocol::of(&connection) {
        Some(Protocol::Pairing) => pairing::pair(&connection, deadline, &host).await,
        // The handshake fails without a protocol that both ends know, so there is always one. This
        // is the way on which only a paired laptop gets anywhere.
        Some(Protocol::Work) | None => work(connection, place, deadline, &host).await,
    }
}

/// Serves the laptop at the other end of `connection`, if it is paired, until the connection ends.
/// It has until `deadline` to say hello, and gives up its `place` then.
async fn work(connection: Connection, place: Place, deadline: Instant, host: &Arc<Host>) {
    let laptop = peer_certificate(&connection);
    let Some(mut paired) = laptop.and_then(|laptop| Paired::known(&host.access, laptop)) else {
        // Before anything else is said, the version included.
        return connection.close(NOT_PAIRED, b"");
    };
    let greeted = async {
        let hello = timeout_at(deadline, hello(&connection, &host.version));
        hello.await.unwrap_or(Err(Ended::Silent))
    };
    let control = match paired.while_paired(greeted).await {
        Ok(control) => control,
        Err(ended) => return close(&connection, &ended),
    };
    connection.set_receive_window(CONNECTION_WINDOW);
    drop(place);
    let mut making = make_ports(host);
    let made = match paired.while_paired(async { Ok((&mut making).await) }).await {
        Ok(made) => made,
        Err(ended) => {
            // The laptop is told first, since making the ports has no limit.
            close(&connection, &ended);
            if let Ok(Ok(ports)) = making.await {
                drop_ports(ports).await;
            }
            return;
        }
    };
    let ports = match made.map_err(Ended::from).flatten() {
        Ok(ports) => ports,
        Err(ended) => return close(&connection, &ended),
    };
    tracing::info!(laptop = %connection.remote_address(), "a laptop is connected");
    let mut served = Served::new(connection, ports, host.limits.answer);
    let Err(ended) = served.run(control, &mut paired).await;
    // The laptop is told first, since ending the agents may take a while.
    close(&served.connection, &ended);
    served.stop().await;
    drop_ports(served.ports).await;
}

/// A connected laptop that is paired, for as long as it is.
struct Paired {
    access: Access,
    laptop: Certificate,
    changes: watch::Receiver<()>,
}

impl Paired {
    /// `laptop`, when `access` knows it.
    fn known(access: &Access, laptop: Certificate) -> Option<Self> {
        // Taken before the question, so that no removal falls between the two.
        let changes = access.changes();
        if access.knows(&laptop) {
            let access = access.clone();
            return Some(Self {
                access,
                laptop,
                changes,
            });
        }
        // Anybody can cause this while a code is valid, so the usual log does not show it.
        tracing::debug!(fingerprint = %laptop.fingerprint(), "a laptop that is not paired was sent away");
        None
    }

    /// Waits until the laptop is not paired any more.
    async fn removed(&mut self) {
        let (access, laptop) = (&self.access, &self.laptop);
        // It fails only without `access`, which would let nobody in either.
        let _ = self.changes.wait_for(|()| !access.knows(laptop)).await;
    }

    /// What `work` gives, or [`Ended::NotPaired`] as soon as the laptop is not paired any more.
    /// `work` is dropped then, or not even begun when the laptop was removed before.
    async fn while_paired<T>(
        &mut self,
        work: impl Future<Output = Result<T, Ended>>,
    ) -> Result<T, Ended> {
        tokio::select! {
            biased;
            () = self.removed() => Err(Ended::NotPaired),
            done = work => done,
        }
    }
}

/// The two halves of a stream that carries messages both ways.
type BothWays = (SendStream, RecvStream);

/// Greets the laptop on the control stream it opens.
async fn hello(connection: &Connection, version: &Version) -> Result<BothWays, Ended> {
    let (mut send, mut recv) = connection.accept_bi().await.map_err(Ended::Gone)?;
    greet(&mut send, &mut recv, version).await?;
    Ok((send, recv))
}

/// Makes the adapters that serve one connection, off the thread of the connections.
fn make_ports(host: &Arc<Host>) -> task::JoinHandle<Result<HostPorts, Ended>> {
    let host = Arc::clone(host);
    spawn_blocking(move || (host.ports)())
}

/// Drops the adapters of one connection, off the thread of the connections, since that waits for the
/// agents to end. The tasks that use them have to be ended before.
async fn drop_ports(ports: HostPorts) {
    // An adapter that panics while it is dropped is gone all the same.
    let _ = spawn_blocking(move || drop(ports)).await;
}

/// Closes the connection, unless it is gone already, and logs why it ended.
fn close(connection: &Connection, ended: &Ended) {
    let gone = connection.close_reason().map(Ended::Gone);
    let ended = gone.as_ref().unwrap_or(ended);
    let reason = ended.reason();
    tracing::info!(laptop = %connection.remote_address(), reason, "a laptop's connection ended");
    connection.close(ended.code(), reason.as_bytes());
}

/// What the streams' readers pass on.
enum Received {
    /// A message of the control stream.
    Control(ToHost),
    /// The laptop opened the stream of a session, whose reports go to `reports`.
    Opened {
        session: SessionId,
        reports: SendStream,
    },
    /// A command for a session, whose stream was opened before.
    Command {
        session: SessionId,
        command: SessionCommand,
    },
}

/// One laptop's connection and all that serves it.
struct Served {
    connection: Connection,
    ports: HostPorts,
    /// The sessions the laptop opened a stream for.
    sessions: HashMap<SessionId, HostedSession>,
    /// The tasks that read and write the streams. One that fails ends the connection.
    tasks: JoinSet<Result<(), Ended>>,
    received: mpsc::Receiver<Received>,
    /// Given to each reader.
    pass_on: mpsc::Sender<Received>,
    /// The most bytes an answer may have.
    limit: u32,
}

impl Served {
    fn new(connection: Connection, ports: HostPorts, limit: u32) -> Self {
        let (pass_on, received) = mpsc::channel(UNREAD_MESSAGES);
        Self {
            connection,
            ports,
            sessions: HashMap::new(),
            tasks: JoinSet::new(),
            received,
            pass_on,
            limit,
        }
    }

    /// Serves the laptop until the connection ends or the laptop is not `paired` any more, and says
    /// which.
    async fn run(&mut self, control: BothWays, paired: &mut Paired) -> Result<Infallible, Ended> {
        paired.while_paired(self.talk(control)).await
    }

    /// Serves the laptop until the connection ends, and says why it did.
    async fn talk(&mut self, control: BothWays) -> Result<Infallible, Ended> {
        // The sending half stays open to the end: that it ends would tell the laptop so.
        let (mut to_laptop, from_laptop) = control;
        let facts = encode(&Facts(self.ports.facts.clone()), MAX_FACTS)?;
        write(&mut to_laptop, &facts).await?;
        self.tasks
            .spawn(read_control(from_laptop, self.pass_on.clone()));
        let mut check_calls = tokio::time::interval(CALLS_CHECKED_EVERY);
        loop {
            let calls_wait = self.sessions.values().any(HostedSession::waits);
            tokio::select! {
                opened = self.connection.accept_bi() => {
                    let stream = opened.map_err(Ended::Gone)?;
                    self.tasks.spawn(read_session(stream, self.pass_on.clone()));
                }
                Some(received) = self.received.recv() => self.take(received)?,
                Some(event) = self.ports.backend_events.next() => self.report(event),
                Some(event) = self.ports.git_events.next() => self.answer(Answer::Git(event)),
                Some(event) = self.ports.files_events.next() => self.answer(Answer::Files(event)),
                Some(call) = self.ports.tool_calls.next() => self.call(call),
                Some(done) = self.tasks.join_next() => done??,
                _ = check_calls.tick(), if calls_wait => {
                    self.sessions.values_mut().for_each(HostedSession::report_abandoned);
                }
            }
        }
    }

    /// Runs what the laptop asked for.
    ///
    /// # Errors
    ///
    /// Returns [`Ended::SecondStream`] when it opens another stream for a session.
    fn take(&mut self, received: Received) -> Result<(), Ended> {
        match received {
            Received::Control(message) => self.control(message),
            Received::Opened { session, reports } => match self.sessions.entry(session) {
                Entry::Occupied(taken) => return Err(Ended::SecondStream(taken.key().clone())),
                Entry::Vacant(free) => {
                    let (sender, to_write) = mpsc::unbounded_channel();
                    self.tasks.spawn(write_reports(reports, to_write));
                    let hosted = HostedSession::new(free.key().clone(), sender);
                    free.insert(hosted);
                }
            },
            Received::Command { session, command } => {
                if matches!(
                    command,
                    SessionCommand::New { .. } | SessionCommand::Load { .. }
                ) {
                    self.pass_on_waiting();
                }
                if let Some(hosted) = self.sessions.get_mut(&session) {
                    hosted.run(command, self.ports.backend.as_ref());
                }
            }
        }
        Ok(())
    }

    fn control(&mut self, message: ToHost) {
        match message {
            ToHost::Notes(notes) => self.ports.notes.replace(notes),
            ToHost::HtmlOffered => self.ports.html.enable(),
            ToHost::GitQuery { request, queries } => {
                let count = queries.len();
                if let Err(error) = self.ports.git.query(request, queries) {
                    self.answer(Answer::Git(answer::git_refused(request, count, &error)));
                }
            }
            ToHost::GitRun { request, steps } => {
                if let Err(error) = self.ports.git.run(request, steps) {
                    self.answer(Answer::Git(answer::git_not_run(request, error)));
                }
            }
            ToHost::Files { request, queries } => match answer::files_refused(request, &queries) {
                Some(refused) => self.answer(Answer::Files(refused)),
                None => self.ports.files.query(request, queries),
            },
        }
    }

    /// Passes on every event and tool call that waits already. Done before a session is opened,
    /// since the laptop takes all that follows the mark of an opening for a part of it: what an
    /// earlier opening of the session left behind has to go out before.
    fn pass_on_waiting(&mut self) {
        while let Ok(event) = self.ports.backend_events.try_recv() {
            self.report(event);
        }
        while let Ok(call) = self.ports.tool_calls.try_recv() {
            self.call(call);
        }
    }

    /// Passes on what the backend reported, in the order it did.
    fn report(&mut self, event: BackendEvent) {
        let session = session_of(&event);
        if let Some(hosted) = self.sessions.get(session) {
            hosted.event(event);
        } else {
            tracing::warn!(%session, "an event came for a session the laptop did not open");
        }
    }

    /// Asks the laptop for the answer to a tool call. Without the session's stream the reply is
    /// dropped, which fails the call.
    fn call(&mut self, call: ToolCall) {
        let session = &call.session;
        if let Some(hosted) = self.sessions.get_mut(session) {
            hosted.call(call);
        } else {
            tracing::warn!(%session, "a call came of a session the laptop did not open");
        }
    }

    fn answer(&mut self, answer: Answer) {
        self.tasks
            .spawn(send_answer(self.connection.clone(), answer, self.limit));
    }

    /// Ends every task of the connection and drops the replies of the calls that still wait.
    async fn stop(&mut self) {
        self.tasks.shutdown().await;
        self.sessions.clear();
    }
}

/// The next message of a stream that lasts as long as the connection.
async fn next<T: DeserializeOwned>(from: &mut RecvStream) -> Result<T, Ended> {
    read(from, MAX_MESSAGE).await?.ok_or(Ended::StreamFinished)
}

async fn write(to: &mut SendStream, frame: &[u8]) -> Result<(), Ended> {
    let written = to.write_all(frame).await;
    written.map_err(|error| FrameError::Io(error.into()).into())
}

/// Passes on the messages of the control stream. It only ends with an error, as
/// [`read_session`] does, or when the connection ends its tasks.
async fn read_control(mut from: RecvStream, to: mpsc::Sender<Received>) -> Result<(), Ended> {
    loop {
        let message = next(&mut from).await?;
        pass_on(&to, Received::Control(message)).await;
    }
}

/// Passes on which session a new stream is for, and then its commands.
async fn read_session(stream: BothWays, to: mpsc::Sender<Received>) -> Result<(), Ended> {
    let (reports, mut from) = stream;
    let Lane { session } = next(&mut from).await?;
    let opened = Received::Opened {
        session: session.clone(),
        reports,
    };
    pass_on(&to, opened).await;
    loop {
        let command = next(&mut from).await?;
        let session = session.clone();
        pass_on(&to, Received::Command { session, command }).await;
    }
}

async fn pass_on(to: &mpsc::Sender<Received>, received: Received) {
    // The connection keeps the receiver until this task has ended.
    let _ = to.send(received).await;
}

/// Writes a session's reports in order. One that cannot be sent is left out and logged, since
/// what follows it can still be told.
async fn write_reports(
    mut to: SendStream,
    mut reports: mpsc::UnboundedReceiver<SessionReport>,
) -> Result<(), Ended> {
    // Fails only when the stream is closed, which writing to it tells.
    let _ = to.set_priority(SESSION_PRIORITY);
    while let Some(report) = reports.recv().await {
        match encode(&report, MAX_MESSAGE) {
            Ok(frame) => write(&mut to, &frame).await?,
            Err(error) => tracing::warn!(%error, "a session's report cannot be sent"),
        }
    }
    Ok(())
}

/// Sends `answer` on a new stream, which ends with it, after the request it is of.
async fn send_answer(connection: Connection, answer: Answer, limit: u32) -> Result<(), Ended> {
    let to = encode(&answer.to(), MAX_ANSWER_TO)?;
    let frame = answer::framed(&answer, limit)?;
    let mut stream = connection.open_uni().await.map_err(Ended::Gone)?;
    // A laptop that stops the stream does not want the answer any more.
    let _ = stream.write_all(&[to, frame].concat()).await;
    Ok(())
}
