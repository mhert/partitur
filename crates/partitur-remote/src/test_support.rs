//! What the tests of a connection share: two sides that are paired and joined over real loopback
//! sockets, a client that speaks the messages itself, a host that serves in-memory ports and keeps
//! its pairings in memory, the app's channels, what the crate logs, and a limit on how long a test
//! waits.
#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::future::pending;
use std::io;
use std::net::SocketAddr;
use std::ops::Deref;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Once, PoisonError};
use std::time::{Duration, SystemTime};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures::{FutureExt, StreamExt};
use partitur_core::testing::{
    MemoryFiles, MemoryGit, RecordingBackend, RecordingReply, at, single_claude,
};
use partitur_core::{
    Backend, BackendError, BackendEvent, BackendId, BackendSessionId, ConfigId, ConfigValueId,
    FilesEvent, GitEvent, HostEvent, HostFacts, HostId, HtmlOffer, MachinePath, NetAddress,
    PartiturTool, PeerTool, PermissionId, PermissionOptionId, PromptContent, RequestId, SessionId,
    SessionSetup, ToolCall, ToolNotes,
};
use quinn::{Connection, ConnectionError, Endpoint, RecvStream, SendStream};
use rustls::sign::CertifiedKey;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::sync::oneshot;
use tokio::task::spawn_blocking;
use tokio::time::error::Elapsed;
use tokio::time::timeout;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::fmt::writer::MutexGuardWriter;

use crate::access::{Access, ClientName, PairedClient, PairingOffer};
use crate::address::Resolver;
use crate::client::Sinks;
use crate::code::PairingCode;
use crate::endpoint::{
    SERVER_NAME, client_config, client_endpoint, host_tls, provider, server_endpoint, shown,
};
use crate::frame::{MAX_ANSWER_TO, MAX_MESSAGE, encode, read};
use crate::hello::{HelloError, greet};
use crate::host::{HostPorts, Hosting, PairingRecords, RecordsError, Server};
use crate::identity::{Certificate, Identity};
use crate::known_hosts::KnownHosts;
use crate::message::{Answer, AnswerTo, Lane};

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

/// The client called `client` that shows `certificate`.
pub(crate) fn client_with(certificate: &Certificate) -> PairedClient {
    PairedClient {
        name: "client".parse().unwrap(),
        certificate: certificate.clone(),
    }
}

/// Offers a new code that is valid from now on.
pub(crate) fn offer_a_code(access: &Access) -> PairingCode {
    let code = PairingCode::generate().unwrap();
    access.set_offer(Some(PairingOffer::starting(
        code.clone(),
        SystemTime::now(),
    )));
    code
}

/// What a host was told to keep.
#[derive(Debug, Clone)]
pub(crate) enum Kept {
    /// A code that is spent.
    Spent(PairingCode),
    /// A client that is paired.
    Client(PairedClient),
}

impl Kept {
    pub(crate) fn is_spent(&self, code: &PairingCode) -> bool {
        matches!(self, Self::Spent(spent) if spent.is_same(code))
    }

    pub(crate) fn is_client(&self, name: &str, certificate: &Certificate) -> bool {
        matches!(self, Self::Client(client)
            if client.name.to_string() == name && client.certificate == *certificate)
    }
}

/// Is asked before anything is kept, and may block, fail or panic.
type Hook = Box<dyn Fn(&Kept) -> Result<(), RecordsError> + Send>;

/// Keeps the pairings of a host in memory and lets `access` learn the clients.
pub(crate) struct MemoryRecords {
    access: Access,
    kept: Mutex<Vec<Kept>>,
    before: Mutex<Hook>,
}

impl MemoryRecords {
    fn new(access: Access) -> Self {
        Self {
            access,
            kept: Mutex::default(),
            before: Mutex::new(Box::new(|_| Ok(()))),
        }
    }

    /// Has `hook` asked from now on.
    pub(crate) fn ask(&self, hook: impl Fn(&Kept) -> Result<(), RecordsError> + Send + 'static) {
        *self.before.lock().unwrap() = Box::new(hook);
    }

    /// All that was kept, in the order of the calls.
    pub(crate) fn kept(&self) -> Vec<Kept> {
        self.kept.lock().unwrap().clone()
    }

    /// Empties what was kept.
    pub(crate) fn forget_all(&self) {
        self.kept.lock().unwrap().clear();
    }

    fn keep(&self, new: Kept) -> Result<(), RecordsError> {
        let before = self.before.lock().unwrap_or_else(PoisonError::into_inner);
        before(&new)?;
        self.kept.lock().unwrap().push(new);
        Ok(())
    }
}

impl PairingRecords for MemoryRecords {
    fn code_spent(&self, code: &PairingCode) -> Result<(), RecordsError> {
        self.keep(Kept::Spent(code.clone()))
    }

    fn remember(&self, name: &ClientName, certificate: &Certificate) -> Result<(), RecordsError> {
        let client = PairedClient {
            name: name.clone(),
            certificate: certificate.clone(),
        };
        self.keep(Kept::Client(client.clone()))?;
        self.access.learn(client);
        Ok(())
    }
}

/// Keeps the hosts a client was paired with in memory.
pub(crate) struct MemoryKnown {
    identity: Arc<Identity>,
    certificates: Mutex<HashMap<HostId, Certificate>>,
    failing: AtomicBool,
}

impl MemoryKnown {
    /// What the client with `identity` knows, which is nothing yet.
    pub(crate) fn new(identity: Arc<Identity>) -> Self {
        Self {
            identity,
            certificates: Mutex::default(),
            failing: AtomicBool::new(false),
        }
    }

    /// Whether everything fails from now on.
    pub(crate) fn fail(&self, failing: bool) {
        self.failing.store(failing, Ordering::SeqCst);
    }

    fn certificates(&self) -> Result<MutexGuard<'_, HashMap<HostId, Certificate>>, RecordsError> {
        if self.failing.load(Ordering::SeqCst) {
            return Err(RecordsError::new("disk failure"));
        }
        Ok(self.certificates.lock().unwrap())
    }
}

impl KnownHosts for MemoryKnown {
    fn identity(&self) -> Result<Arc<Identity>, RecordsError> {
        self.certificates().map(|_| Arc::clone(&self.identity))
    }

    fn client(&self) -> ClientName {
        "test client".parse().unwrap()
    }

    fn certificate(&self, host: &HostId) -> Result<Option<Certificate>, RecordsError> {
        Ok(self.certificates()?.get(host).cloned())
    }

    fn remember(&self, host: &HostId, certificate: &Certificate) -> Result<(), RecordsError> {
        let mut certificates = self.certificates()?;
        certificates.insert(host.clone(), certificate.clone());
        Ok(())
    }

    fn forget(&self, host: &HostId) -> Result<(), RecordsError> {
        self.certificates()?.remove(host);
        Ok(())
    }
}

/// What the client of a test needs to connect to a host it is paired with, and the test's hold on
/// whom that host lets in.
pub(crate) struct Keys {
    /// The host's certificate.
    pub(crate) host: Certificate,
    /// The client's identity.
    pub(crate) client: Arc<Identity>,
    pub(crate) access: Access,
    /// What the host was told to keep.
    pub(crate) records: Arc<MemoryRecords>,
}

impl Keys {
    /// Removes the client from those the host knows.
    pub(crate) fn unpair(&self) {
        self.access.set_clients(Vec::new());
    }
}

/// What a new host listens with on a free port, and the keys of the one client it knows.
pub(crate) fn hosting() -> (Hosting, Keys) {
    let identity = Identity::generate().unwrap();
    let client = Identity::generate().unwrap();
    let access = Access::new(vec![client_with(client.certificate())]);
    let keys = Keys {
        host: identity.certificate().clone(),
        client: Arc::new(client),
        access: access.clone(),
        records: Arc::new(MemoryRecords::new(access.clone())),
    };
    let hosting = Hosting {
        listen: "127.0.0.1:0".parse().unwrap(),
        identity,
        access,
        records: Arc::<MemoryRecords>::clone(&keys.records),
        version: VERSION.parse().unwrap(),
    };
    (hosting, keys)
}

/// `address` as the user types it.
pub(crate) fn typed(address: SocketAddr) -> NetAddress {
    address.to_string().parse().unwrap()
}

/// A resolver to which every name leads to `addresses`.
pub(crate) fn leading_to(addresses: &[SocketAddr]) -> Resolver {
    let addresses = addresses.to_vec();
    Box::new(move |_, _| {
        let addresses = addresses.clone();
        async move { Ok(addresses) }.boxed()
    })
}

/// A look-up that takes as long as this is held, as the system's does that asks a server which does
/// not answer: it holds a thread, and nothing can end it.
pub(crate) struct HangingLookUp {
    begun: Arc<AtomicBool>,
    /// Dropping it ends the look-up.
    _release: std::sync::mpsc::Sender<()>,
}

impl HangingLookUp {
    pub(crate) fn new() -> (Resolver, Self) {
        let (release, released) = std::sync::mpsc::channel::<()>();
        let (released, begun) = (Arc::new(Mutex::new(released)), Arc::<AtomicBool>::default());
        let look_up = Self {
            begun: Arc::clone(&begun),
            _release: release,
        };
        let resolver: Resolver = Box::new(move |_, _| {
            let (released, begun) = (Arc::clone(&released), Arc::clone(&begun));
            let wait = move || {
                begun.store(true, Ordering::SeqCst);
                let _ = released.lock().unwrap().recv();
            };
            spawn_blocking(wait).map(|_| Ok(Vec::new())).boxed()
        });
        (resolver, look_up)
    }

    pub(crate) fn has_begun(&self) -> bool {
        self.begun.load(Ordering::SeqCst)
    }
}

/// A client's end for the host at `address` that does `tls`.
pub(crate) fn connecting_with(address: SocketAddr, tls: rustls::ClientConfig) -> Endpoint {
    client_endpoint(address, client_config(tls).unwrap()).unwrap()
}

/// A client's end for the host at `address`, which lets in the one that shows `certificate` alone
/// and shows that of `identity`.
pub(crate) fn endpoint_trusting(
    address: SocketAddr,
    certificate: &Certificate,
    identity: &Identity,
) -> Endpoint {
    connecting_with(address, host_tls(certificate, identity).unwrap())
}

/// The certificate of `identity` with the key of another one, as somebody shows it who has only
/// seen the certificate.
pub(crate) fn without_its_key(identity: &Certificate) -> CertifiedKey {
    let (_, other_key) = shown(&Identity::generate().unwrap());
    let key = provider().key_provider.load_private_key(other_key);
    CertifiedKey::new(vec![identity.as_der().to_vec().into()], key.unwrap())
}

/// What each end makes of one attempt to connect.
pub(crate) struct Attempt {
    pub(crate) host: Result<Connection, ConnectionError>,
    pub(crate) client: Result<Connection, ConnectionError>,
    pub(crate) keys: Keys,
}

/// Connects to a host listening on `listen` that shows `identity`, trusting `trusted` alone. The
/// host knows the client.
pub(crate) async fn attempt(listen: &str, identity: &Identity, trusted: &Certificate) -> Attempt {
    let (_, keys) = hosting();
    let access = keys.access.clone();
    let server = server_endpoint(listen.parse().unwrap(), identity, access).unwrap();
    let address = server.local_addr().unwrap();
    let endpoint = endpoint_trusting(address, trusted, &keys.client);
    let connecting = endpoint.connect(address, SERVER_NAME).unwrap();
    let (host, client) =
        within(async { tokio::join!(async { server.accept().await.unwrap().await }, connecting) })
            .await;
    Attempt { host, client, keys }
}

/// A connection between two sides that are paired.
pub(crate) struct Pair {
    pub(crate) host: Connection,
    pub(crate) client: Connection,
    /// Those of the client. The host they name is not this one.
    pub(crate) keys: Keys,
}

pub(crate) async fn pair() -> Pair {
    let identity = Identity::generate().unwrap();
    let attempt = attempt("127.0.0.1:0", &identity, identity.certificate()).await;
    Pair {
        host: attempt.host.unwrap(),
        client: attempt.client.unwrap(),
        keys: attempt.keys,
    }
}

/// The stream a host accepts once the client has sent something on it.
pub(crate) async fn accepted(connection: &Connection) -> (SendStream, RecvStream) {
    within(connection.accept_bi()).await.unwrap()
}

/// A client's end that speaks the messages itself, connected to a host.
pub(crate) struct TestClient {
    pub(crate) connection: Connection,
}

/// The two halves of a stream that carries messages both ways.
pub(crate) struct Stream {
    pub(crate) send: SendStream,
    pub(crate) recv: RecvStream,
}

impl TestClient {
    /// Connects to the host at `address` with `keys`.
    pub(crate) async fn connect(address: SocketAddr, keys: &Keys) -> Result<Self, ConnectionError> {
        let endpoint = endpoint_trusting(address, &keys.host, &keys.client);
        Self::through(&endpoint, address).await
    }

    /// Connects to the host at `address` as `identity`, to pair with it.
    pub(crate) async fn pairing(
        address: SocketAddr,
        host: &Certificate,
        identity: &Identity,
    ) -> Result<Self, ConnectionError> {
        let mut tls = host_tls(host, identity).unwrap();
        tls.alpn_protocols = vec![b"partitur-pairing-1".to_vec()];
        let endpoint = connecting_with(address, tls);
        Self::through(&endpoint, address).await
    }

    /// Connects to the host at `address` through `endpoint`.
    pub(crate) async fn through(
        endpoint: &Endpoint,
        address: SocketAddr,
    ) -> Result<Self, ConnectionError> {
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
        let to: Option<AnswerTo> = within(read(&mut stream, MAX_ANSWER_TO)).await.unwrap();
        let answer: Option<Answer> = within(read(&mut stream, MAX_MESSAGE)).await.unwrap();
        assert_eq!(answer.as_ref().map(Answer::to), to);
        // Nothing else is on its stream.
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
        config_error: None,
        home: Some(at("/home/host")),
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
        keep: Box::new(()),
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

/// All that this crate logged since [`capture_the_log`].
static LOGGED: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// Writes to [`LOGGED`].
struct Log;

impl<'log> MakeWriter<'log> for Log {
    type Writer = MutexGuardWriter<'log, Vec<u8>>;

    fn make_writer(&'log self) -> Self::Writer {
        LOGGED.make_writer()
    }
}

/// Keeps what this crate logs from `debug` on, on every thread and for the rest of the run.
pub(crate) fn capture_the_log() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        tracing_subscriber::fmt()
            .with_env_filter("partitur_remote=debug")
            .with_ansi(false)
            .with_writer(Log)
            .init();
    });
}

/// The logged lines that hold `text`.
pub(crate) fn logged(text: &str) -> Vec<String> {
    let logged = LOGGED.lock().unwrap_or_else(PoisonError::into_inner);
    let logged = String::from_utf8_lossy(&logged);
    let lines = logged.lines().filter(|line| line.contains(text));
    lines.map(str::to_owned).collect()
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
    pub(crate) keys: Keys,
    sides: tokio::sync::mpsc::UnboundedReceiver<Side>,
}

impl TestHost {
    pub(crate) fn start() -> Self {
        let (told, sides) = tokio::sync::mpsc::unbounded_channel();
        let make = move || {
            let (ports, side) = ports();
            told.send(side).unwrap();
            Ok::<HostPorts, io::Error>(ports)
        };
        let (hosting, keys) = hosting();
        Self {
            server: Held::new(Server::start(hosting, make).unwrap()),
            keys,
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
