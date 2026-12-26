//! The host's side: it serves this machine's agents, git and files to the laptops that connect.
//!
//! [`Server`] listens on a thread of its own. Each laptop that was greeted gets a set of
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
//! adapters are dropped, which ends the agents. Nothing is kept for a laptop that comes back.

mod ended;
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
use tokio::sync::{mpsc, oneshot};
use tokio::task::{JoinSet, spawn_blocking};
use tokio::time::timeout;

use crate::answer;
use crate::endpoint::{CLOSING_LIMIT, LoopbackAddr, ServeError, server_endpoint};
use crate::frame::{FrameError, MAX_MESSAGE, encode, read};
use crate::hello::greet;
use crate::identity::Identity;
use crate::message::{Answer, Facts, Lane, SessionCommand, SessionReport, ToHost, session_of};
use ended::Ended;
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
}

/// What bounds a connection.
#[derive(Debug, Clone, Copy)]
struct Limits {
    /// How long a laptop has for its hello.
    hello: Duration,
    /// The most bytes an answer of git or of the files may have.
    answer: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            hello: Duration::from_secs(10),
            answer: MAX_MESSAGE,
        }
    }
}

/// What every connection is served with.
struct Host {
    version: Version,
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
    /// Listens on `listen` with the certificate of `identity` for laptops that run `version`.
    /// Each connection is served by adapters of its own, which `ports` makes on a thread where
    /// it may take its time; an error refuses the connection, and the laptop is told it with
    /// its causes.
    ///
    /// # Errors
    ///
    /// Returns [`ServeError::Runtime`] when the runtime cannot be built, [`ServeError::Listen`]
    /// when the address cannot be listened on, [`ServeError::Certificate`] when the certificate
    /// cannot be used, and [`ServeError::Spawn`] when the thread cannot be started.
    pub fn start<E>(
        listen: LoopbackAddr,
        identity: &Identity,
        version: Version,
        ports: impl Fn() -> Result<HostPorts, E> + Send + Sync + 'static,
    ) -> Result<Self, ServeError>
    where
        E: Error + Send + 'static,
    {
        Self::start_within(listen, identity, version, ports, Limits::default())
    }

    /// [`start`](Self::start) with other limits.
    fn start_within<E>(
        listen: LoopbackAddr,
        identity: &Identity,
        version: Version,
        ports: impl Fn() -> Result<HostPorts, E> + Send + Sync + 'static,
        limits: Limits,
    ) -> Result<Self, ServeError>
    where
        E: Error + Send + 'static,
    {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(ServeError::Runtime)?;
        let endpoint = {
            let _runtime = runtime.enter();
            server_endpoint(listen, identity)?
        };
        let address = listen.get();
        let address = endpoint
            .local_addr()
            .map_err(|error| ServeError::Listen { address, error })?;
        let host = Host {
            version,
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

/// Serves every laptop that connects to `endpoint` until `stopped` resolves, and returns once
/// every connection has ended and the laptops had [`CLOSING_LIMIT`] to hear of it.
async fn accept(endpoint: Endpoint, host: Arc<Host>, mut stopped: oneshot::Receiver<()>) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            _ = &mut stopped => break,
            Some(incoming) = endpoint.accept() => {
                connections.spawn(serve(incoming, Arc::clone(&host)));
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

/// Serves one laptop until its connection ends.
async fn serve(incoming: Incoming, host: Arc<Host>) {
    let laptop = incoming.remote_address();
    let connection = match incoming.await {
        Ok(connection) => connection,
        Err(error) => {
            tracing::info!(%laptop, %error, "a laptop did not connect");
            return;
        }
    };
    let (control, ports) = match welcome(&connection, &host).await {
        Ok(welcomed) => welcomed,
        Err(ended) => return close(&connection, ended),
    };
    tracing::info!(%laptop, "a laptop is connected");
    let mut served = Served::new(connection, ports, host.limits.answer);
    let Err(ended) = served.run(control).await;
    // The laptop is told first, since ending the agents may take a while.
    close(&served.connection, ended);
    served.stop().await;
    served.drop_ports().await;
}

/// The two halves of a stream that carries messages both ways.
type BothWays = (SendStream, RecvStream);

/// Greets the laptop on the control stream it opens, and makes the adapters that serve it.
async fn welcome(
    connection: &Connection,
    host: &Arc<Host>,
) -> Result<(BothWays, HostPorts), Ended> {
    let hello = async {
        let (mut send, mut recv) = connection.accept_bi().await.map_err(Ended::Gone)?;
        greet(&mut send, &mut recv, &host.version).await?;
        Ok((send, recv))
    };
    let control = timeout(host.limits.hello, hello)
        .await
        .unwrap_or(Err(Ended::Silent))?;
    let making = Arc::clone(host);
    let ports = spawn_blocking(move || (making.ports)()).await??;
    Ok((control, ports))
}

/// Closes the connection, unless it is gone already, and logs why it ended.
fn close(connection: &Connection, ended: Ended) {
    let ended = connection.close_reason().map_or(ended, Ended::Gone);
    let reason = ended.reason();
    tracing::info!(laptop = %connection.remote_address(), reason, "a laptop's connection ended");
    connection.close(0u8.into(), reason.as_bytes());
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

    /// Serves the laptop until the connection ends, and says why it did.
    async fn run(&mut self, control: BothWays) -> Result<Infallible, Ended> {
        // The sending half stays open to the end: that it ends would tell the laptop so.
        let (mut to_laptop, from_laptop) = control;
        let facts = encode(&Facts(self.ports.facts.clone()), MAX_MESSAGE)?;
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

    /// Drops the adapters, off the thread of the connections, since that waits for the agents to
    /// end. The tasks have to be ended before.
    async fn drop_ports(self) {
        let ports = self.ports;
        // An adapter that panics while it is dropped is gone all the same.
        let _ = spawn_blocking(move || drop(ports)).await;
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

/// Sends `answer` alone on a new stream, which ends with it.
async fn send_answer(connection: Connection, answer: Answer, limit: u32) -> Result<(), Ended> {
    let frame = answer::framed(&answer, limit)?;
    let mut stream = connection.open_uni().await.map_err(Ended::Gone)?;
    // A laptop that stops the stream does not want the answer any more.
    let _ = stream.write_all(&frame).await;
    Ok(())
}
