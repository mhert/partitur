//! What the tests of a connection share: two sides joined over real loopback sockets, a laptop
//! that speaks the messages itself, a host that serves in-memory ports, the app's channels, and a
//! limit on how long a test waits.
#![allow(clippy::unwrap_used)]

use std::future::pending;
use std::net::SocketAddr;
use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures::StreamExt;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use partitur_core::testing::{
    MemoryFiles, MemoryGit, RecordingBackend, RecordingReply, at, single_claude,
};
use partitur_core::{
    Backend, BackendError, BackendEvent, BackendId, BackendSessionId, ConfigId, ConfigValueId,
    FilesEvent, GitEvent, HostEvent, HostFacts, HtmlOffer, MachinePath, PartiturTool, PeerTool,
    PermissionId, PermissionOptionId, PromptContent, RequestId, SessionId, SessionSetup, ToolCall,
    ToolNotes,
};
use quinn::{Connection, ConnectionError, RecvStream, SendStream};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::sync::oneshot;
use tokio::time::error::Elapsed;
use tokio::time::timeout;

use crate::endpoint::{Certificate, SERVER_NAME, ServerIdentity, client_endpoint, server_endpoint};
use crate::frame::{MAX_MESSAGE, encode, read};
use crate::hello::{HelloError, greet};
use crate::host::{HostPorts, Server};
use crate::laptop::Sinks;
use crate::message::{Answer, Lane};

/// The version both sides run.
pub(crate) const VERSION: &str = "0.9.0";

/// How long the tests wait.
static PATIENCE: Patience = Patience::new(Duration::from_secs(10), Duration::from_millis(200));

/// What `work` gives. A test whose work hangs fails here instead of holding up the suite.
pub(crate) async fn within<T>(work: impl Future<Output = T>) -> T {
    PATIENCE.wait(work).await.unwrap()
}

/// A limit on each wait. After the first that ran out, the others wait only briefly: the run has
/// failed, and when the host does not answer at all, nearly every test would wait to the end.
struct Patience {
    at_first: Duration,
    afterwards: Duration,
    /// Whether a wait ran out already.
    ran_out: AtomicBool,
}

impl Patience {
    const fn new(at_first: Duration, afterwards: Duration) -> Self {
        Self {
            at_first,
            afterwards,
            ran_out: AtomicBool::new(false),
        }
    }

    fn limit(&self) -> Duration {
        if self.ran_out.load(Ordering::Relaxed) {
            self.afterwards
        } else {
            self.at_first
        }
    }

    async fn wait<T>(&self, work: impl Future<Output = T>) -> Result<T, Elapsed> {
        let done = timeout(self.limit(), work).await;
        if done.is_err() {
            self.ran_out.store(true, Ordering::Relaxed);
        }
        done
    }
}

#[tokio::test]
async fn after_a_wait_that_ran_out_the_others_are_brief() {
    let (at_first, afterwards) = (Duration::from_millis(2), Duration::from_millis(1));
    let patience = Patience::new(at_first, afterwards);

    assert_eq!(patience.wait(async { 1 }).await.unwrap(), 1);
    assert_eq!(patience.limit(), at_first);

    patience.wait(pending::<()>()).await.unwrap_err();
    assert_eq!(patience.limit(), afterwards);
}

/// Drops `value` on a thread of its own, for a drop that waits. What it returns resolves when
/// that is done.
pub(crate) fn dropping<T: Send + 'static>(value: T) -> oneshot::Receiver<()> {
    let (done, dropped) = oneshot::channel();
    std::thread::spawn(move || {
        drop(value);
        // A test that failed meanwhile does not wait any more.
        let _ = done.send(());
    });
    dropped
}

/// What a test uses and whose drop waits for a thread to end. A test that is done with it does
/// not wait for that, so a drop that hangs fails only the tests that are about it, which use
/// [`dropped`](Self::dropped).
pub(crate) struct Held<T: Send + 'static>(Option<T>);

impl<T: Send + 'static> Held<T> {
    pub(crate) fn new(value: T) -> Self {
        Self(Some(value))
    }

    /// Drops the value and waits until that is done.
    pub(crate) async fn dropped(mut self) {
        within(dropping(self.0.take())).await.unwrap();
    }
}

impl<T: Send + 'static> Deref for Held<T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.0.as_ref().unwrap()
    }
}

impl<T: Send + 'static> Drop for Held<T> {
    fn drop(&mut self) {
        let value = self.0.take();
        std::thread::spawn(move || drop(value));
    }
}

/// What each end makes of one attempt to connect.
pub(crate) struct Attempt {
    pub(crate) host: Result<Connection, ConnectionError>,
    pub(crate) laptop: Result<Connection, ConnectionError>,
}

/// Connects to a host listening on `listen` that shows `identity`, trusting `trusted` alone.
pub(crate) async fn attempt(
    listen: &str,
    identity: &ServerIdentity,
    trusted: &Certificate,
) -> Attempt {
    let server = server_endpoint(listen.parse().unwrap(), identity).unwrap();
    let address = server.local_addr().unwrap();
    let client = client_endpoint(address.try_into().unwrap(), trusted).unwrap();
    let connecting = client.connect(address, SERVER_NAME).unwrap();
    let (host, laptop) =
        within(async { tokio::join!(async { server.accept().await.unwrap().await }, connecting) })
            .await;
    Attempt { host, laptop }
}

/// A connection whose laptop trusts its host.
pub(crate) struct Pair {
    pub(crate) host: Connection,
    pub(crate) laptop: Connection,
}

pub(crate) async fn pair() -> Pair {
    let identity = ServerIdentity::generate().unwrap();
    let attempt = attempt("127.0.0.1:0", &identity, identity.certificate()).await;
    Pair {
        host: attempt.host.unwrap(),
        laptop: attempt.laptop.unwrap(),
    }
}

/// The stream a host accepts once the laptop has sent something on it.
pub(crate) async fn accepted(connection: &Connection) -> (SendStream, RecvStream) {
    within(connection.accept_bi()).await.unwrap()
}

/// A laptop's end that speaks the messages itself, connected to a host.
pub(crate) struct TestLaptop {
    pub(crate) connection: Connection,
}

/// The two halves of a stream that carries messages both ways.
pub(crate) struct Stream {
    pub(crate) send: SendStream,
    pub(crate) recv: RecvStream,
}

impl TestLaptop {
    /// Connects to the host at `address`, trusting `trusted` alone.
    pub(crate) async fn connect(
        address: SocketAddr,
        trusted: &Certificate,
    ) -> Result<Self, ConnectionError> {
        let endpoint = client_endpoint(address.try_into().unwrap(), trusted).unwrap();
        let connecting = endpoint.connect(address, SERVER_NAME).unwrap();
        Ok(Self {
            connection: within(connecting).await?,
        })
    }

    /// The control stream, after a hello of `version`.
    pub(crate) async fn greet(&self, version: &str) -> Result<Stream, HelloError> {
        let (mut send, mut recv) = self.connection.open_bi().await?;
        within(greet(&mut send, &mut recv, &version.parse().unwrap())).await?;
        Ok(Stream { send, recv })
    }

    /// A stream for `session`.
    pub(crate) async fn lane(&self, session: &SessionId) -> Stream {
        let (send, recv) = within(self.connection.open_bi()).await.unwrap();
        let mut stream = Stream { send, recv };
        let session = session.clone();
        stream.send(&Lane { session }).await;
        stream
    }

    /// The next answer to a request of git or of the files.
    pub(crate) async fn answer(&self) -> Answer {
        let mut stream = within(self.connection.accept_uni()).await.unwrap();
        let answer = within(read(&mut stream, MAX_MESSAGE)).await.unwrap();
        // It is alone on its stream.
        let end: Option<Answer> = within(read(&mut stream, MAX_MESSAGE)).await.unwrap();
        assert_eq!(end, None);
        answer.unwrap()
    }

    /// The reason the host closed the connection with.
    pub(crate) async fn closed(&self) -> String {
        let closed = within(self.connection.closed()).await.to_string();
        let reason = closed
            .strip_prefix("closed by peer: ")
            .and_then(|reason| reason.strip_suffix(" (code 0)"));
        // One the host did not close itself fails the comparison with what it was.
        reason.unwrap_or(&closed).to_owned()
    }
}

impl Stream {
    pub(crate) async fn send<T: Serialize>(&mut self, message: &T) {
        let frame = encode(message, MAX_MESSAGE).unwrap();
        within(self.send.write_all(&frame)).await.unwrap();
    }

    pub(crate) async fn next<T: DeserializeOwned>(&mut self) -> T {
        within(read(&mut self.recv, MAX_MESSAGE))
            .await
            .unwrap()
            .unwrap()
    }
}

/// A [`RecordingBackend`] that tells on which thread it was dropped.
struct WatchedBackend {
    inner: RecordingBackend,
    dropped: Option<oneshot::Sender<Option<String>>>,
}

impl Drop for WatchedBackend {
    fn drop(&mut self) {
        let thread = std::thread::current().name().map(str::to_owned);
        if let Some(dropped) = self.dropped.take() {
            let _ = dropped.send(thread);
        }
    }
}

impl Backend for WatchedBackend {
    fn new_session(
        &self,
        request: RequestId,
        session: SessionId,
        backend: &BackendId,
        cwd: &MachinePath,
        setup: SessionSetup,
    ) -> Result<(), BackendError> {
        self.inner
            .new_session(request, session, backend, cwd, setup)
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
        self.inner
            .load_session(request, session, backend, backend_session, cwd, setup)
    }

    fn prompt(&self, session: SessionId, content: Vec<PromptContent>) -> Result<(), BackendError> {
        self.inner.prompt(session, content)
    }

    fn cancel(&self, session: SessionId) -> Result<(), BackendError> {
        self.inner.cancel(session)
    }

    fn close_session(&self, session: SessionId) -> Result<(), BackendError> {
        self.inner.close_session(session)
    }

    fn set_config(
        &self,
        session: SessionId,
        option: &ConfigId,
        value: &ConfigValueId,
    ) -> Result<(), BackendError> {
        self.inner.set_config(session, option, value)
    }

    fn respond_permission(
        &self,
        session: SessionId,
        permission: PermissionId,
        option: Option<PermissionOptionId>,
    ) -> Result<(), BackendError> {
        self.inner.respond_permission(session, permission, option)
    }
}

/// The test's hold on the ports made for one connection.
pub(crate) struct Side {
    pub(crate) backend: RecordingBackend,
    pub(crate) git: MemoryGit,
    pub(crate) files: MemoryFiles,
    pub(crate) notes: ToolNotes,
    pub(crate) html: HtmlOffer,
    pub(crate) events: UnboundedSender<BackendEvent>,
    pub(crate) git_events: UnboundedSender<GitEvent>,
    pub(crate) files_events: UnboundedSender<FilesEvent>,
    pub(crate) calls: UnboundedSender<ToolCall>,
    /// Gets the name of the thread the backend was dropped on.
    pub(crate) dropped: oneshot::Receiver<Option<String>>,
}

impl Side {
    pub(crate) fn report(&self, event: BackendEvent) {
        self.events.unbounded_send(event).unwrap();
    }

    /// Lets the session's agent call a tool. Returns the call's reply.
    pub(crate) fn call(&self, session: &SessionId) -> Arc<RecordingReply> {
        let reply = RecordingReply::new();
        self.calls
            .unbounded_send(ToolCall {
                session: session.clone(),
                tool: PartiturTool::Peers(PeerTool::ListSessions),
                reply: reply.clone(),
            })
            .unwrap();
        reply
    }
}

pub(crate) fn facts() -> HostFacts {
    let (backends, default) = single_claude();
    HostFacts {
        home: Some(at("/home/pc")),
        temp_dirs: vec![at("/tmp")],
        backends,
        default,
    }
}

/// In-memory ports and the test's hold on them.
pub(crate) fn ports() -> (HostPorts, Side) {
    let backend = RecordingBackend::new();
    let (git, files) = (MemoryGit::new(), MemoryFiles::new());
    let (notes, html) = (ToolNotes::default(), HtmlOffer::default());
    let (events, backend_events) = unbounded();
    let (git_sender, git_events) = unbounded();
    let (files_sender, files_events) = unbounded();
    let (calls, tool_calls) = unbounded();
    let (dropping, dropped) = oneshot::channel();
    let ports = HostPorts {
        backend: Box::new(WatchedBackend {
            inner: backend.clone(),
            dropped: Some(dropping),
        }),
        git: Box::new(git.clone()),
        files: Box::new(files.clone()),
        notes: notes.clone(),
        html: html.clone(),
        facts: facts(),
        backend_events,
        git_events,
        files_events,
        tool_calls,
    };
    let side = Side {
        backend,
        git,
        files,
        notes,
        html,
        events,
        git_events: git_sender,
        files_events: files_sender,
        calls,
        dropped,
    };
    (ports, side)
}

/// Waits until `done` holds, for what a fake records without telling anybody.
pub(crate) async fn until(done: impl Fn() -> bool) {
    within(async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
}

/// A host with in-memory ports.
pub(crate) struct TestHost {
    pub(crate) server: Held<Server>,
    pub(crate) identity: ServerIdentity,
    sides: tokio::sync::mpsc::UnboundedReceiver<Side>,
}

impl TestHost {
    pub(crate) fn start() -> Self {
        let (told, sides) = tokio::sync::mpsc::unbounded_channel();
        let make = move || {
            let (ports, side) = ports();
            told.send(side).unwrap();
            Ok::<HostPorts, std::io::Error>(ports)
        };
        let identity = ServerIdentity::generate().unwrap();
        let listen = "127.0.0.1:0".parse().unwrap();
        let version = VERSION.parse().unwrap();
        Self {
            server: Held::new(Server::start(listen, &identity, version, make).unwrap()),
            identity,
            sides,
        }
    }

    /// The test's hold on the ports made for the next connection.
    pub(crate) async fn side(&mut self) -> Side {
        within(self.sides.recv()).await.unwrap()
    }
}

/// What the app is told, as it comes out of its channels.
pub(crate) struct Told {
    pub(crate) backend: UnboundedReceiver<BackendEvent>,
    pub(crate) git: UnboundedReceiver<GitEvent>,
    pub(crate) files: UnboundedReceiver<FilesEvent>,
    pub(crate) calls: UnboundedReceiver<ToolCall>,
    pub(crate) hosts: UnboundedReceiver<HostEvent>,
}

/// The app's channels.
pub(crate) fn sinks() -> (Sinks, Told) {
    let (backend_sink, backend) = unbounded();
    let (git_sink, git) = unbounded();
    let (files_sink, files) = unbounded();
    let (calls_sink, calls) = unbounded();
    let (hosts_sink, hosts) = unbounded();
    let sinks = Sinks {
        backend: backend_sink,
        git: git_sink,
        files: files_sink,
        calls: calls_sink,
        hosts: hosts_sink,
    };
    let told = Told {
        backend,
        git,
        files,
        calls,
        hosts,
    };
    (sinks, told)
}

pub(crate) async fn next<T>(from: &mut UnboundedReceiver<T>) -> T {
    within(from.next()).await.unwrap()
}

/// All that waits in `from`.
pub(crate) fn drained<T>(from: &mut UnboundedReceiver<T>) -> Vec<T> {
    std::iter::from_fn(|| from.try_recv().ok()).collect()
}

pub(crate) fn claude() -> BackendId {
    BackendId::try_from("claude").unwrap()
}

pub(crate) fn created(session: &SessionId, request: u64) -> BackendEvent {
    BackendEvent::SessionCreated {
        request: RequestId(request),
        session: session.clone(),
        backend_session: BackendSessionId::new("b-1"),
        config: Vec::new(),
    }
}
