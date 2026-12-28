#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};

use futures::channel::mpsc::UnboundedReceiver;
use futures::{FutureExt, StreamExt};
use partitur_core::testing::{Call, GitCall, at, at_host};
use partitur_core::{
    AgentUpdate, FilesAnswer, GitAnswer, HostFacts, PartiturTool, PeerTool, PermissionAnswer,
    PermissionOptionId, PictureBytes, ProjectId, Rejection, SessionFailure, ToolRole,
};
use quinn::crypto::rustls::HandshakeData;
use quinn::{Connection, ConnectionError, Endpoint};
use rustls::sign::SingleCertAndKey;
use tokio::sync::oneshot;

use super::*;
use crate::endpoint::{NOT_PAIRED, listening_with, server_endpoint, server_tls};
use crate::frame::{MAX_ANSWER_TO, MAX_HELLO, MAX_MESSAGE, encode};
use crate::hello::greet;
use crate::message::{Answer, AnswerTo, CallId, Facts, Hello, Lane, SessionReport};
use crate::test_support::{
    HangingLookUp, Held, Keys, Side, Stream, TestHost, Told, VERSION, accepted, claude, created,
    drained, facts, hosting, leading_to, next, pair, sinks, typed, until, within, without_its_key,
};

/// The app's end: a connection to the host `host`, and what it feeds into the app's channels.
struct Window {
    remote: Held<RemoteHost>,
    notes: ToolNotes,
    html: HtmlOffer,
    backend: UnboundedReceiver<BackendEvent>,
    git: UnboundedReceiver<GitEvent>,
    files: UnboundedReceiver<FilesEvent>,
    calls: UnboundedReceiver<ToolCall>,
    hosts: UnboundedReceiver<HostEvent>,
}

type ReadPicture = Result<PictureBytes, FilesError>;

/// What a connection is made with, but for the host's address.
struct Setup {
    version: &'static str,
    notes: ToolNotes,
    html: HtmlOffer,
    limit: Duration,
    resolver: Resolver,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            version: VERSION,
            notes: ToolNotes::default(),
            html: HtmlOffer::default(),
            limit: CONNECT_LIMIT,
            resolver: system_resolver(),
        }
    }
}

impl Setup {
    /// Starts to connect to the host at `address` with `keys`.
    fn connect(self, address: SocketAddr, keys: &Keys) -> Window {
        self.connect_to(typed(address), keys)
    }

    /// Starts to connect to the host at `address`, as the user typed it, with `keys`.
    fn connect_to(self, address: NetAddress, keys: &Keys) -> Window {
        let (sinks, told) = sinks();
        let to = HostAddress {
            host: partitur_core::testing::host("host"),
            link: HostLinkId(1),
            address,
            certificate: keys.host.clone(),
            identity: Arc::clone(&keys.client),
        };
        let version = self.version.parse().unwrap();
        let (notes, html) = (self.notes.clone(), self.html.clone());
        let (limit, resolver) = (self.limit, self.resolver);
        let remote =
            RemoteHost::connect_within(to, version, notes, html, sinks, limit, resolver).unwrap();
        let Told {
            backend,
            git,
            files,
            calls,
            hosts,
        } = told;
        Window {
            remote: Held::new(remote),
            notes: self.notes,
            html: self.html,
            backend,
            git,
            files,
            calls,
            hosts,
        }
    }
}

impl Window {
    async fn connected(&mut self) {
        let event = next(&mut self.hosts).await;
        assert!(matches!(event, HostEvent::Connected { .. }), "{event:?}");
    }

    /// Waits until the host is lost, and returns the reason.
    async fn lost(&mut self) -> String {
        match next(&mut self.hosts).await {
            HostEvent::Lost {
                host,
                link: HostLinkId(1),
                reason,
            } if host == partitur_core::testing::host("host") => reason,
            other => panic!("not lost: {other:?}"),
        }
    }

    fn new_session(&self, session: &SessionId, request: u64) -> Result<(), BackendError> {
        self.remote.new_session(
            RequestId(request),
            session.clone(),
            &claude(),
            &at_host("host", "/w"),
            SessionSetup::for_role(ToolRole::Plain),
        )
    }

    fn load_session(&self, session: &SessionId, request: u64) -> Result<(), BackendError> {
        self.remote.load_session(
            RequestId(request),
            session.clone(),
            &claude(),
            &BackendSessionId::new("b-1"),
            &at_host("host", "/w"),
            SessionSetup::for_role(ToolRole::Child),
        )
    }

    fn head(&self, request: u64) -> Result<(), GitError> {
        let queries = vec![GitQuery::Head(at_host("host", "/w"))];
        Git::query(&*self.remote, GitRequestId(request), queries)
    }

    /// Reads the picture `source` with request 7. What is told comes with whether the state was
    /// unlocked meanwhile.
    fn read_image(&self, source: MachinePath) -> oneshot::Receiver<(ReadPicture, bool)> {
        let (told, read) = oneshot::channel();
        let state = Arc::clone(&self.remote.0.state);
        self.remote
            .read_image(FilesRequestId(7), source, move |picture| {
                let unlocked = state.try_lock().is_ok();
                told.send((picture, unlocked)).unwrap();
            });
        read
    }

    fn read(&self, request: u64) {
        let queries = vec![FilesQuery::Read(at_host("host", "/w/a"))];
        Files::query(&*self.remote, FilesRequestId(request), queries);
    }
}

fn go() -> Vec<PromptContent> {
    vec![PromptContent::Text("go".into())]
}

fn text(session: &SessionId, text: &str) -> BackendEvent {
    BackendEvent::Update {
        session: session.clone(),
        update: AgentUpdate::AgentText(text.into()),
    }
}

fn exited(session: &SessionId) -> BackendEvent {
    BackendEvent::SessionClosed {
        session: session.clone(),
        error: SessionFailure::AgentExited,
    }
}

fn list_sessions() -> PartiturTool {
    PartiturTool::Peers(PeerTool::ListSessions)
}

/// Whether `error` says that the host is not connected, in the words the user reads.
fn not_connected(error: &impl ToString) -> bool {
    error.to_string() == "host is not connected"
}

impl TestHost {
    async fn connected(&mut self, setup: Setup) -> (Window, Side) {
        let mut window = setup.connect(self.server.address(), &self.keys);
        window.connected().await;
        (window, self.side().await)
    }
}

/// Opens `session` with `request`, which `side` answers.
async fn open(window: &mut Window, side: &Side, session: &SessionId, request: u64) {
    let calls = side.backend.calls().len();
    window.new_session(session, request).unwrap();
    until(|| side.backend.calls().len() > calls).await;
    side.report(created(session, request));
    assert_eq!(next(&mut window.backend).await, created(session, request));
}

/// A host that speaks the messages itself.
struct ScriptedHost {
    endpoint: Endpoint,
    keys: Keys,
}

impl ScriptedHost {
    fn listen() -> Self {
        let (host, keys) = hosting();
        Self {
            endpoint: server_endpoint(host.listen, &host.identity, host.access).unwrap(),
            keys,
        }
    }

    fn connect(&self, setup: Setup) -> Window {
        setup.connect(self.endpoint.local_addr().unwrap(), &self.keys)
    }

    /// The connection of the next client and the control stream it opened.
    async fn accept(&self) -> (Connection, Stream) {
        let connection = within(async { self.endpoint.accept().await.unwrap().await });
        let connection = connection.await.unwrap();
        let (send, recv) = accepted(&connection).await;
        (connection, Stream { send, recv })
    }

    /// A window that is connected to this host, the connection and its control stream.
    async fn connected(&self, setup: Setup) -> (Window, Connection, Stream) {
        let mut window = self.connect(setup);
        let (connection, mut control) = self.accept().await;
        greeted(&mut control).await;
        control.send(&Facts(facts())).await;
        window.connected().await;
        (window, connection, control)
    }
}

async fn greeted(control: &mut Stream) {
    let version = VERSION.parse().unwrap();
    within(greet(&mut control.send, &mut control.recv, &version))
        .await
        .unwrap();
}

/// The stream the client opened for `session`.
async fn lane_of(connection: &Connection, session: &SessionId) -> Stream {
    let (send, recv) = accepted(connection).await;
    let mut lane = Stream { send, recv };
    let session = session.clone();
    assert_eq!(lane.next::<Lane>().await, Lane { session });
    lane
}

/// The stream of `session`, which the client opened with `request`, and which is live. The mark
/// of the opening is returned as well.
async fn live(
    window: &mut Window,
    connection: &Connection,
    session: &SessionId,
    request: u64,
) -> (Stream, OpeningId) {
    window.new_session(session, request).unwrap();
    let mut lane = lane_of(connection, session).await;
    let opening = opening(&mut lane).await;
    lane.send(&SessionReport::Opening(opening)).await;
    lane.send(&SessionReport::Event(created(session, request)))
        .await;
    assert_eq!(next(&mut window.backend).await, created(session, request));
    (lane, opening)
}

/// The mark of the `New` that comes next.
async fn opening(lane: &mut Stream) -> OpeningId {
    match lane.next().await {
        SessionCommand::New { opening, .. } => opening,
        other => panic!("not opened: {other:?}"),
    }
}

async fn send_answer(connection: &Connection, answer: &Answer) {
    send_answer_as(connection, &answer.to(), answer).await;
}

/// Sends `answer` as that to the request `to`.
async fn send_answer_as(connection: &Connection, to: &AnswerTo, answer: &Answer) {
    let mut stream = connection.open_uni().await.unwrap();
    let to = encode(to, MAX_ANSWER_TO).unwrap();
    let answer = encode(answer, MAX_MESSAGE).unwrap();
    // At once, since the client may stop the stream after the first message.
    within(stream.write_all(&[to, answer].concat()))
        .await
        .unwrap();
    stream.finish().unwrap();
}

#[tokio::test]
async fn connecting_reports_what_the_host_offers() {
    let host = TestHost::start();
    let mut window = Setup::default().connect(host.server.address(), &host.keys);

    let told = facts();
    assert_eq!(
        next(&mut window.hosts).await,
        HostEvent::Connected {
            link: HostLinkId(1),
            host: partitur_core::testing::host("host"),
            facts: HostFacts {
                home: Some(at_host("host", "/home/host")),
                temp_dirs: vec![at_host("host", "/tmp")],
                ..told
            },
        }
    );
    assert_eq!(window.remote.host(), &partitur_core::testing::host("host"));
}

/// What the user reads when nothing answers at `address`.
fn no_answer_at(address: &impl ToString) -> String {
    let address = address.to_string();
    format!(
        "host does not answer at {address}; check that \"partitur serve\" runs there and that the \
         network lets UDP through"
    )
}

#[tokio::test]
async fn a_silent_address_names_what_to_check() {
    let silent = UdpSocket::bind("127.0.0.1:0").unwrap();
    let address = silent.local_addr().unwrap();
    let (_, keys) = hosting();
    let setup = Setup {
        limit: Duration::from_millis(200),
        ..Setup::default()
    };

    let mut window = setup.connect(address, &keys);

    let error = window.new_session(&SessionId::new(), 1).unwrap_err();
    assert!(not_connected(&error), "{error}");
    let reason = window.lost().await;
    assert_eq!(reason, no_answer_at(&address));
    let error = window.head(1).unwrap_err();
    assert!(not_connected(&error), "{error}");
}

/// The limit covers all that comes before the host is connected, not only the connection.
#[tokio::test]
async fn a_host_that_stops_answering_is_lost_too() {
    for hello in [false, true] {
        let host = ScriptedHost::listen();
        let address = host.endpoint.local_addr().unwrap();
        let mut window = host.connect(Setup {
            limit: Duration::from_millis(500),
            ..Setup::default()
        });

        // On a busy machine the client may give up before the host gets as far.
        let version = VERSION.parse().unwrap();
        let stops_answering = async {
            if let Some(incoming) = host.endpoint.accept().await
                && let Ok(connection) = incoming.await
                && let Ok((mut send, mut recv)) = connection.accept_bi().await
            {
                if hello {
                    let _ = greet(&mut send, &mut recv, &version).await;
                }
                std::future::pending::<()>().await;
            }
            std::future::pending::<String>().await
        };

        let reason = tokio::select! {
            reason = window.lost() => reason,
            reason = stops_answering => reason,
        };
        assert_eq!(reason, no_answer_at(&address));
    }
}

#[test]
fn connecting_may_take_ten_seconds() {
    assert_eq!(CONNECT_LIMIT, Duration::from_secs(10));
}

#[tokio::test]
async fn a_host_of_another_version_is_lost_with_both_versions() {
    let host = TestHost::start();
    let setup = Setup {
        version: "0.10.0",
        ..Setup::default()
    };

    let mut window = setup.connect(host.server.address(), &host.keys);

    assert_eq!(
        window.lost().await,
        "this computer runs Partitur 0.10.0 and host runs 0.9.0; update host"
    );
}

#[tokio::test]
async fn a_host_of_a_long_version_is_lost_with_a_short_reason() {
    let host = ScriptedHost::listen();
    let mut window = host.connect(Setup::default());
    let (_connection, mut control) = host.accept().await;
    let hello = Hello {
        version: format!("0.8.0-{}", "a".repeat(60_000)),
    };
    let frame = encode(&hello, MAX_HELLO).unwrap();
    within(control.send.write_all(&frame)).await.unwrap();

    let reason = window.lost().await;

    assert!(reason.len() < 200, "{}", reason.len());
    assert!(reason.ends_with("; update host"), "{reason}");
}

#[tokio::test]
async fn a_host_whose_version_is_no_version_is_lost_with_a_short_reason() {
    let host = ScriptedHost::listen();
    let mut window = host.connect(Setup::default());
    let (_connection, mut control) = host.accept().await;
    let hello = Hello {
        version: "x".repeat(60_000),
    };
    let frame = encode(&hello, MAX_HELLO).unwrap();
    within(control.send.write_all(&frame)).await.unwrap();

    let reason = window.lost().await;

    assert!(reason.starts_with("cannot connect to host: "), "{reason}");
    assert!(reason.len() < 600, "{}", reason.len());
}

#[tokio::test]
async fn another_host_is_named_as_such() {
    let host = TestHost::start();
    let address = host.server.address();
    let (_, other) = hosting();

    let mut window = Setup::default().connect(address, &other);

    assert_eq!(
        window.lost().await,
        format!("the computer at {address} is not the host that was paired")
    );
}

/// The host's certificate is shown to everybody who connects, so it alone proves nothing.
#[tokio::test]
async fn a_host_that_shows_the_certificate_without_its_key_is_refused() {
    let (host, keys) = hosting();
    let mut tls = server_tls(&host.identity, host.access).unwrap();
    let shown = SingleCertAndKey::from(without_its_key(&keys.host));
    tls.cert_resolver = Arc::new(shown);
    let impostor = listening_with(host.listen, tls).unwrap();

    let mut window = Setup::default().connect(impostor.local_addr().unwrap(), &keys);
    let refused = within(async { impostor.accept().await.unwrap().await }).await;

    assert!(refused.is_err());
    let reason = window.lost().await;
    assert!(reason.starts_with("cannot connect to host: "), "{reason}");
    assert!(reason.contains("BadSignature"), "{reason}");
}

/// Everybody can answer at the address, and what they say when they close the connection is theirs.
#[tokio::test]
async fn the_words_of_a_stranger_are_not_shown() {
    let (host, keys) = hosting();
    let mut tls = server_tls(&host.identity, host.access).unwrap();
    tls.alpn_protocols = vec![b"another".to_vec()];
    let stranger = listening_with(host.listen, tls).unwrap();

    let mut window = Setup::default().connect(stranger.local_addr().unwrap(), &keys);
    let refused = within(async { stranger.accept().await.unwrap().await }).await;

    // What it says, by which its words are found again.
    let said = refused.unwrap_err().to_string();
    let words = "peer doesn't support any known protocol";
    assert!(said.contains(words), "{said}");
    let reason = window.lost().await;
    assert!(reason.starts_with("cannot connect to host: "), "{reason}");
    assert!(!reason.contains(words), "{reason}");
}

const UNKNOWN: &str = "host does not know this computer; pair it again";

#[tokio::test]
async fn a_host_that_does_not_know_the_client_says_so() {
    let host = TestHost::start();
    host.keys.unpair();

    let mut window = Setup::default().connect(host.server.address(), &host.keys);

    assert_eq!(window.lost().await, UNKNOWN);
}

/// As a host does while it offers a code: it lets a stranger through the handshake alone.
#[tokio::test]
async fn a_host_that_refuses_the_client_after_the_handshake_says_so_too() {
    for greets in [false, true] {
        let host = ScriptedHost::listen();
        let mut window = host.connect(Setup::default());
        let (connection, mut control) = host.accept().await;
        if greets {
            greeted(&mut control).await;
        }

        connection.close(NOT_PAIRED, b"");

        assert_eq!(window.lost().await, UNKNOWN);
    }
}

#[tokio::test]
async fn a_client_that_is_unpaired_while_it_is_connected_is_told() {
    let mut host = TestHost::start();
    let (mut window, side) = host.connected(Setup::default()).await;
    let session = SessionId::new();
    open(&mut window, &side, &session, 1).await;

    host.keys.unpair();

    assert_eq!(window.lost().await, UNKNOWN);
    assert_eq!(
        drained(&mut window.backend),
        [BackendEvent::SessionClosed {
            session,
            error: SessionFailure::RequestFailed("the connection to host was lost".into()),
        }]
    );
    within(side.dropped).await.unwrap();
}

#[tokio::test]
async fn an_address_nothing_can_listen_on_is_lost_at_once() {
    let (_, keys) = hosting();

    let mut window = Setup::default().connect_to("0.0.0.0".parse().unwrap(), &keys);

    assert_eq!(
        window.lost().await,
        "cannot connect to host: nothing can be reached at 0.0.0.0: \
         invalid remote address: 0.0.0.0:7411"
    );
}

/// The name that was typed is this computer's own business.
#[tokio::test]
async fn a_name_is_looked_up() {
    let (mut hosting, keys) = hosting();
    // The first one that works, so that no time is lost with the others.
    let addresses = ("localhost", 0).to_socket_addrs().unwrap();
    hosting.listen = { addresses }
        .find(|address| UdpSocket::bind(address).is_ok())
        .unwrap();
    let endpoint = server_endpoint(hosting.listen, &hosting.identity, hosting.access).unwrap();
    let port = endpoint.local_addr().unwrap().port();
    let host = ScriptedHost { endpoint, keys };
    let address = format!("localhost:{port}").parse().unwrap();

    let mut window = Setup::default().connect_to(address, &host.keys);
    let (connection, mut control) = host.accept().await;
    greeted(&mut control).await;
    control.send(&Facts(facts())).await;

    window.connected().await;
    let handshake = connection.handshake_data().unwrap();
    let handshake = handshake.downcast::<HandshakeData>().unwrap();
    assert_eq!(handshake.server_name.as_deref(), Some("partitur"));
}

/// The address that the tests of several addresses type.
fn typed_host() -> NetAddress {
    "host.test".parse().unwrap()
}

#[tokio::test]
async fn a_name_that_leads_nowhere_says_so() {
    let (_, keys) = hosting();
    let unknown: Resolver =
        Box::new(|_, _| async { Err(std::io::Error::other("no such name")) }.boxed());

    for (resolver, error) in [
        (unknown, "no such name"),
        (leading_to(&[]), "it has no address"),
    ] {
        let setup = Setup {
            resolver,
            ..Setup::default()
        };
        let mut window = setup.connect_to(typed_host(), &keys);

        assert_eq!(
            window.lost().await,
            format!("cannot connect to host: cannot look up host.test: {error}")
        );
    }
}

/// A setup under which every name leads to `addresses`.
fn leads_to(addresses: &[SocketAddr]) -> Setup {
    Setup {
        resolver: leading_to(addresses),
        ..Setup::default()
    }
}

#[tokio::test]
async fn the_next_address_is_tried() {
    let host = TestHost::start();
    let address = host.server.address();
    let swallows = UdpSocket::bind("127.0.0.1:0").unwrap();
    let silent = swallows.local_addr().unwrap();
    let another = TestHost::start();
    let none = "0.0.0.0:7411".parse().unwrap();

    for addresses in [
        &[silent, address][..],
        &[address, silent],
        &[none, address],
        &[another.server.address(), address],
    ] {
        let mut window = leads_to(addresses).connect_to(typed_host(), &host.keys);

        window.connected().await;
    }
}

const OTHER: &str = "the computer at host.test is not the host that was paired";

/// An address that refuses does not keep the others from being tried. When none connects, its
/// answer is what the user reads.
#[tokio::test]
async fn an_answer_that_refuses_is_final() {
    let (host, another) = (TestHost::start(), TestHost::start());
    host.keys.unpair();
    let (refuses, another) = (host.server.address(), another.server.address());
    let swallows = UdpSocket::bind("127.0.0.1:0").unwrap();
    let silent = swallows.local_addr().unwrap();
    let none = "0.0.0.0:7411".parse().unwrap();
    let expected = [
        (vec![another, none], OTHER.to_owned()),
        (vec![silent, another], OTHER.to_owned()),
        (vec![another, silent], OTHER.to_owned()),
        (vec![refuses, silent], UNKNOWN.to_owned()),
        // The first one counts.
        (vec![another, refuses], OTHER.to_owned()),
        (vec![refuses, another], UNKNOWN.to_owned()),
        // Without an answer, silence says more than an address that is none.
        (vec![none, silent], no_answer_at(&"host.test")),
        (vec![silent, none], no_answer_at(&"host.test")),
    ];
    let windows = expected.map(|(addresses, expected)| {
        let setup = Setup {
            limit: Duration::from_secs(5),
            ..leads_to(&addresses)
        };
        (
            setup.connect_to(typed_host(), &host.keys),
            addresses,
            expected,
        )
    });

    for (mut window, addresses, expected) in windows {
        assert_eq!(window.lost().await, expected, "{addresses:?}");
    }
}

/// The time to connect is one for all addresses together.
#[tokio::test]
async fn no_address_is_tried_after_the_time_is_up() {
    let host = TestHost::start();
    let swallows = UdpSocket::bind("127.0.0.1:0").unwrap();
    let addresses = [swallows.local_addr().unwrap(), host.server.address()];
    let setup = Setup {
        limit: Duration::from_millis(200),
        ..leads_to(&addresses)
    };

    let mut window = setup.connect_to(typed_host(), &host.keys);

    assert_eq!(window.lost().await, no_answer_at(&"host.test"));
}

/// Nothing can end the look-up, so nobody waits for it.
#[tokio::test]
async fn a_host_can_be_dropped_during_the_look_up() {
    let (_, keys) = hosting();
    let (resolver, look_up) = HangingLookUp::new();
    let setup = Setup {
        limit: Duration::from_secs(60),
        resolver,
        ..Setup::default()
    };
    let mut window = setup.connect_to(typed_host(), &keys);
    until(|| look_up.has_begun()).await;

    window.remote.dropped().await;

    assert!(matches!(
        window.hosts.try_recv(),
        Ok(HostEvent::Lost { .. })
    ));
}

#[tokio::test]
async fn a_look_up_that_hangs_is_given_up() {
    let (_, keys) = hosting();
    let (resolver, _look_up) = HangingLookUp::new();
    let setup = Setup {
        limit: Duration::from_millis(200),
        resolver,
        ..Setup::default()
    };

    let mut window = setup.connect_to(typed_host(), &keys);

    assert_eq!(
        window.lost().await,
        "cannot connect to host: cannot look up host.test: timed out"
    );
}

#[tokio::test]
async fn a_session_is_live_from_its_answer_to_its_end() {
    let mut host = TestHost::start();
    let (mut window, side) = host.connected(Setup::default()).await;
    let session = SessionId::new();
    let unknown = || Err(BackendError::UnknownSession(session.clone()));

    assert_eq!(window.remote.prompt(session.clone(), go()), unknown());
    window.new_session(&session, 1).unwrap();
    assert_eq!(window.remote.prompt(session.clone(), go()), unknown());
    until(|| side.backend.calls().len() == 1).await;
    side.report(created(&session, 1));
    assert_eq!(next(&mut window.backend).await, created(&session, 1));

    window.remote.prompt(session.clone(), go()).unwrap();
    until(|| side.backend.calls().len() == 2).await;
    side.report(text(&session, "hello"));
    side.report(exited(&session));
    assert_eq!(next(&mut window.backend).await, text(&session, "hello"));
    assert_eq!(next(&mut window.backend).await, exited(&session));

    assert_eq!(window.remote.prompt(session.clone(), go()), unknown());
    assert_eq!(window.remote.cancel(session.clone()), unknown());
    // It has ended already, which is no error.
    window.remote.close_session(session.clone()).unwrap();
}

#[tokio::test]
async fn every_command_reaches_the_hosts_backend() {
    let mut host = TestHost::start();
    let (mut window, side) = host.connected(Setup::default()).await;
    let session = SessionId::new();
    window.load_session(&session, 3).unwrap();
    until(|| side.backend.calls().len() == 1).await;
    let loaded = BackendEvent::SessionLoaded {
        request: RequestId(3),
        session: session.clone(),
        config: Vec::new(),
    };
    side.report(loaded.clone());
    assert_eq!(next(&mut window.backend).await, loaded);

    let (option, value) = (ConfigId::new("model"), ConfigValueId::new("fast"));
    let permission = PermissionId(5);
    let answer = PermissionAnswer::Rejected {
        option: Some(PermissionOptionId::new("reject")),
        rejection: Rejection::by_rule(),
    };
    let remote = &*window.remote;
    remote.prompt(session.clone(), go()).unwrap();
    remote.cancel(session.clone()).unwrap();
    remote.set_config(session.clone(), &option, &value).unwrap();
    remote
        .respond_permission(session.clone(), permission, answer.clone())
        .unwrap();
    remote.close_session(session.clone()).unwrap();
    // It is not open any more, so nothing is sent.
    remote.close_session(session.clone()).unwrap();
    window.new_session(&session, 4).unwrap();

    until(|| side.backend.calls().len() == 7).await;
    assert_eq!(
        side.backend.calls(),
        [
            Call::LoadSession {
                request: RequestId(3),
                session: session.clone(),
                backend: claude(),
                backend_session: BackendSessionId::new("b-1"),
                cwd: at("/w"),
                role: ToolRole::Child,
            },
            Call::Prompt {
                session: session.clone(),
                content: go(),
            },
            Call::Cancel {
                session: session.clone(),
            },
            Call::SetConfig {
                session: session.clone(),
                option,
                value,
            },
            Call::RespondPermission {
                session: session.clone(),
                permission,
                answer,
            },
            Call::CloseSession {
                session: session.clone(),
            },
            Call::NewSession {
                request: RequestId(4),
                session,
                backend: claude(),
                cwd: at("/w"),
                role: ToolRole::Plain,
            },
        ]
    );
}

/// The app opens a session again without closing it when it switches the backend.
#[tokio::test]
async fn a_session_that_is_opened_again_is_closed_first() {
    let mut host = TestHost::start();
    let (mut window, side) = host.connected(Setup::default()).await;
    let session = SessionId::new();
    open(&mut window, &side, &session, 1).await;

    window.load_session(&session, 2).unwrap();
    // Nor does it wait for the answer to the last one.
    window.new_session(&session, 3).unwrap();

    until(|| side.backend.calls().len() == 5).await;
    let closed = Call::CloseSession {
        session: session.clone(),
    };
    let calls = side.backend.calls();
    assert!(matches!(calls[0], Call::NewSession { .. }));
    assert_eq!(calls[1], closed);
    assert!(matches!(calls[2], Call::LoadSession { .. }));
    assert_eq!(calls[3], closed);
    assert!(matches!(calls[4], Call::NewSession { .. }));
}

#[tokio::test]
async fn events_of_the_closed_opening_are_dropped() {
    let host = ScriptedHost::listen();
    let (mut window, connection, _control) = host.connected(Setup::default()).await;
    let session = SessionId::new();
    let (mut lane, first) = live(&mut window, &connection, &session, 1).await;

    window.remote.close_session(session.clone()).unwrap();
    window.new_session(&session, 2).unwrap();
    assert_eq!(lane.next::<SessionCommand>().await, SessionCommand::Close);
    let second = opening(&mut lane).await;
    assert_ne!(first, second);
    for report in [
        SessionReport::Event(text(&session, "last words")),
        SessionReport::Event(exited(&session)),
        SessionReport::Call {
            call: CallId(1),
            tool: list_sessions(),
        },
        SessionReport::Opening(second),
        SessionReport::Event(created(&session, 2)),
        SessionReport::Event(text(&session, "hello again")),
    ] {
        lane.send(&report).await;
    }

    assert_eq!(next(&mut window.backend).await, created(&session, 2));
    assert_eq!(
        next(&mut window.backend).await,
        text(&session, "hello again")
    );
    assert_eq!(drained(&mut window.calls), []);
}

#[tokio::test]
async fn a_call_can_be_answered_once() {
    let mut host = TestHost::start();
    let (mut window, side) = host.connected(Setup::default()).await;
    let session = SessionId::new();
    open(&mut window, &side, &session, 1).await;

    let agents = side.call(&session);
    let call = next(&mut window.calls).await;

    assert_eq!(
        (call.session, call.tool),
        (session.clone(), list_sessions())
    );
    assert!(call.reply.is_waiting());
    call.reply.send(Ok("first".into()));
    assert!(!call.reply.is_waiting());
    call.reply.send(Ok("second".into()));
    window.remote.cancel(session).unwrap();
    // The answers went ahead of it.
    until(|| side.backend.calls().len() == 2).await;
    assert_eq!(agents.answers(), [Ok("first".to_owned())]);
}

#[tokio::test]
async fn an_abandoned_call_takes_no_answer() {
    let host = ScriptedHost::listen();
    let (mut window, connection, _control) = host.connected(Setup::default()).await;
    let session = SessionId::new();
    let (mut lane, _) = live(&mut window, &connection, &session, 1).await;
    lane.send(&SessionReport::Call {
        call: CallId(3),
        tool: list_sessions(),
    })
    .await;
    let call = next(&mut window.calls).await;
    assert!(call.reply.is_waiting());

    lane.send(&SessionReport::Abandoned { call: CallId(3) })
        .await;
    until(|| !call.reply.is_waiting()).await;
    call.reply.send(Ok("late".into()));
    window.remote.cancel(session).unwrap();

    assert_eq!(lane.next::<SessionCommand>().await, SessionCommand::Cancel);
}

#[tokio::test]
async fn a_host_that_names_another_session_changes_nothing() {
    let host = ScriptedHost::listen();
    let (mut window, connection, _control) = host.connected(Setup::default()).await;
    let (a, b) = (SessionId::new(), SessionId::new());
    let (mut lane, _) = live(&mut window, &connection, &a, 1).await;
    let _other = live(&mut window, &connection, &b, 2).await;

    lane.send(&SessionReport::Event(text(&b, "not mine"))).await;
    lane.send(&SessionReport::Event(exited(&b))).await;
    lane.send(&SessionReport::Event(text(&a, "mine"))).await;
    assert_eq!(next(&mut window.backend).await, text(&a, "mine"));
    window.remote.prompt(b, go()).unwrap();

    // A call names no session of its own: it is one of the session whose stream it comes on.
    lane.send(&SessionReport::Call {
        call: CallId(1),
        tool: list_sessions(),
    })
    .await;
    assert_eq!(next(&mut window.calls).await.session, a);

    // An answer to a request that was never made goes nowhere.
    let commit = |request| GitEvent::Answered {
        request: GitRequestId(request),
        answers: vec![Ok(GitAnswer::Commit("abc".into()))],
    };
    window.head(1).unwrap();
    send_answer(&connection, &Answer::Git(commit(9))).await;
    send_answer(&connection, &Answer::Git(commit(1))).await;
    assert_eq!(next(&mut window.git).await, commit(1));
    connection.close(0u8.into(), b"");
    window.lost().await;
    assert_eq!(drained(&mut window.git), []);
}

#[tokio::test]
async fn an_answer_nobody_asked_for_is_not_read() {
    let host = ScriptedHost::listen();
    let (mut window, connection, _control) = host.connected(Setup::default()).await;
    let commit = |request| {
        Answer::Git(GitEvent::Answered {
            request: GitRequestId(request),
            answers: vec![Ok(GitAnswer::Commit("abc".into()))],
        })
    };
    window.head(1).unwrap();
    send_answer(&connection, &commit(1)).await;
    let answered = next(&mut window.git).await;
    assert_eq!(Answer::Git(answered), commit(1));
    window.read(2);

    for to in [
        AnswerTo::Git(GitRequestId(9)),
        AnswerTo::Files(FilesRequestId(9)),
        // One that was answered already, and one that is of the files.
        AnswerTo::Git(GitRequestId(1)),
        AnswerTo::Git(GitRequestId(2)),
    ] {
        let mut stream = connection.open_uni().await.unwrap();
        let frame = encode(&to, MAX_ANSWER_TO).unwrap();
        within(stream.write_all(&frame)).await.unwrap();

        let stopped = within(stream.stopped()).await.unwrap();
        assert_eq!(stopped, Some(0u8.into()), "{to:?}");
    }

    window.head(3).unwrap();
    send_answer(&connection, &commit(3)).await;
    let answered = next(&mut window.git).await;
    assert_eq!(Answer::Git(answered), commit(3));
}

/// Even of a request that is open only one answer is read, however the first one goes on.
#[tokio::test]
async fn a_second_answer_to_one_request_is_not_read() {
    let host = ScriptedHost::listen();
    let (window, connection, _control) = host.connected(Setup::default()).await;
    window.head(1).unwrap();
    let frame = encode(&AnswerTo::Git(GitRequestId(1)), MAX_ANSWER_TO).unwrap();

    let mut streams = Vec::new();
    for _ in 0..2 {
        let mut stream = connection.open_uni().await.unwrap();
        within(stream.write_all(&frame)).await.unwrap();
        streams.push(stream);
    }

    // Whichever is read first is the answer.
    let stopped = streams.iter().map(|stream| Box::pin(stream.stopped()));
    let (stopped, _, others) = within(futures::future::select_all(stopped)).await;
    assert_eq!(stopped.unwrap(), Some(0u8.into()));
    assert_eq!(others.len(), 1);
    let other = futures::future::join_all(others);
    let other = tokio::time::timeout(Duration::from_millis(50), other).await;
    assert!(other.is_err(), "both were stopped");
}

#[tokio::test]
async fn facts_that_do_not_hold_end_the_connection() {
    let without_its_default = HostFacts {
        default: BackendId::try_from("codex").unwrap(),
        ..facts()
    };
    let without_its_default = encode(&Facts(without_its_default), MAX_MESSAGE).unwrap();
    for (frame, why) in [
        (
            without_its_default,
            "the host offers no agent of the name of its default one",
        ),
        (
            1_048_577_u32.to_be_bytes().to_vec(),
            "a message of 1048577 bytes is over the limit of 1048576",
        ),
    ] {
        let host = ScriptedHost::listen();
        let mut window = host.connect(Setup::default());
        let (connection, mut control) = host.accept().await;
        greeted(&mut control).await;

        within(control.send.write_all(&frame)).await.unwrap();

        assert_eq!(
            window.lost().await,
            format!("cannot connect to host: {why}")
        );
        within(connection.closed()).await;
    }
}

#[tokio::test]
async fn an_answer_has_as_many_parts_as_its_request() {
    let host = ScriptedHost::listen();
    let (mut window, connection, _control) = host.connected(Setup::default()).await;
    let folder = at_host("host", "/w");
    let queries = vec![GitQuery::Head(folder.clone()), GitQuery::Changes(folder)];
    Git::query(&*window.remote, GitRequestId(1), queries).unwrap();

    let answer = Answer::Git(GitEvent::Answered {
        request: GitRequestId(1),
        answers: vec![Ok(GitAnswer::Commit("abc".into()))],
    });
    send_answer(&connection, &answer).await;

    let GitEvent::Answered { request, answers } = next(&mut window.git).await else {
        panic!("no answer to the queries");
    };
    assert_eq!((request, answers.len()), (GitRequestId(1), 2));
    assert!(
        answers
            .iter()
            .all(|answer| matches!(answer, Err(GitError::Unavailable(_)))),
        "{answers:?}"
    );
}

#[tokio::test]
async fn git_and_file_answers_are_on_the_hosts_paths() {
    let mut host = TestHost::start();
    let (mut window, side) = host.connected(Setup::default()).await;
    side.git.set_toplevel("/w/a", "/w");
    side.files.add_folder("/w");

    let queries = vec![GitQuery::Toplevel(at_host("host", "/w/a"))];
    Git::query(&*window.remote, GitRequestId(1), queries).unwrap();
    let queries = vec![FilesQuery::Scan(at_host("host", "/w"))];
    Files::query(&*window.remote, FilesRequestId(2), queries);
    until(|| side.git.waiting() == 1 && side.files.waiting() == 1).await;
    for event in side.git.answer() {
        side.git_events.unbounded_send(event).unwrap();
    }
    for event in side.files.answer() {
        side.files_events.unbounded_send(event).unwrap();
    }

    assert_eq!(
        next(&mut window.git).await,
        GitEvent::Answered {
            request: GitRequestId(1),
            answers: vec![Ok(GitAnswer::Folder(at_host("host", "/w")))],
        }
    );
    let FilesEvent::Answered { request, answers } = next(&mut window.files).await;
    assert_eq!(request, FilesRequestId(2));
    assert!(
        matches!(answers.as_slice(), [Ok(FilesAnswer::Scanned(listing))]
            if listing.root == at_host("host", "/w")),
        "{answers:?}"
    );
}

#[tokio::test]
async fn git_steps_run_on_the_host() {
    let mut host = TestHost::start();
    let (mut window, side) = host.connected(Setup::default()).await;
    let fetch = GitStep::Fetch {
        repository: at_host("host", "/w"),
        remote: "origin".into(),
    };

    window.remote.run(GitRequestId(1), vec![fetch]).unwrap();
    until(|| side.git.waiting() == 1).await;
    assert_eq!(
        side.git.calls(),
        [GitCall::Fetch {
            repository: at("/w"),
            remote: "origin".into(),
        }]
    );
    let ran = GitEvent::Ran {
        request: GitRequestId(1),
        done: 1,
        result: Ok(()),
    };
    side.git_events.unbounded_send(ran.clone()).unwrap();

    assert_eq!(next(&mut window.git).await, ran);
}

#[tokio::test]
async fn another_machines_path_is_refused() {
    let mut host = TestHost::start();
    let (mut window, side) = host.connected(Setup::default()).await;
    let wrong = |path| WrongMachine {
        path,
        asked: Machine::Host(partitur_core::testing::host("host")),
    };
    let session = SessionId::new();
    let setup = || SessionSetup::for_role(ToolRole::Plain);
    let (here, there) = (at("/w"), at_host("host", "/w"));

    let remote = &*window.remote;
    for (foreign, paths) in [
        (&here, [&here, &there]),
        (&here, [&there, &here]),
        (&at_host("mac", "/w"), [&there, &at_host("mac", "/w")]),
    ] {
        let queries = paths.map(|path| GitQuery::Head(path.clone())).to_vec();
        assert_eq!(
            Git::query(remote, GitRequestId(1), queries),
            Err(GitError::WrongMachine(wrong(foreign.clone())))
        );
        let steps = vec![GitStep::RemoveWorktree {
            repository: paths[0].clone(),
            path: paths[1].clone(),
        }];
        assert_eq!(
            remote.run(GitRequestId(2), steps),
            Err(GitError::WrongMachine(wrong(foreign.clone())))
        );
        let paths = paths.map(Clone::clone).to_vec();
        let queries = vec![
            FilesQuery::Read(at_host("host", "/w/a")),
            FilesQuery::Resolve(paths),
        ];
        Files::query(remote, FilesRequestId(3), queries);
        let error = Err(FilesError::WrongMachine(wrong(foreign.clone())));
        assert_eq!(
            window.files.try_recv().unwrap(),
            FilesEvent::Answered {
                request: FilesRequestId(3),
                answers: vec![error.clone(), error],
            }
        );
    }
    let refused = || Err(BackendError::WrongMachine(wrong(here.clone())));
    let request = RequestId(1);
    assert_eq!(
        remote.new_session(request, session.clone(), &claude(), &here, setup()),
        refused()
    );
    let old = BackendSessionId::new("b-1");
    assert_eq!(
        remote.load_session(request, session, &claude(), &old, &here, setup()),
        refused()
    );

    // The host hears of the next requests alone.
    window.head(4).unwrap();
    window.read(5);
    window.new_session(&SessionId::new(), 6).unwrap();
    until(|| side.files.waiting() == 1 && side.backend.calls().len() == 1).await;
    assert_eq!(side.git.calls().len(), 1);
    assert_eq!(side.files.queries(), [FilesQuery::Read(at("/w/a"))]);
}

#[tokio::test]
async fn what_the_client_keeps_is_not_asked_of_a_host() {
    let mut host = TestHost::start();
    let (mut window, side) = host.connected(Setup::default()).await;
    let source = at_host("host", "/w/a.png");

    for query in [
        FilesQuery::Settings(ProjectId::new()),
        FilesQuery::KeepImage {
            source: source.clone(),
            dir: "/kept".into(),
        },
        FilesQuery::StoreImage {
            source: source.clone(),
            dir: "/kept".into(),
            picture: PictureBytes::new(vec![1]),
        },
    ] {
        let queries = vec![FilesQuery::ReadImage(source.clone()), query];
        Files::query(&*window.remote, FilesRequestId(1), queries);

        let FilesEvent::Answered { request, answers } = window.files.try_recv().unwrap();
        assert_eq!((request, answers.len()), (FilesRequestId(1), 2));
        assert!(
            answers
                .iter()
                .all(|answer| matches!(answer, Err(FilesError::Unavailable(_)))),
            "{answers:?}"
        );
    }

    window.read(2);
    until(|| side.files.waiting() == 1).await;
    assert_eq!(side.files.queries(), [FilesQuery::Read(at("/w/a"))]);
}

#[tokio::test]
async fn a_picture_is_told_to_who_asked_for_it_alone() {
    let mut host = TestHost::start();
    let (mut window, side) = host.connected(Setup::default()).await;
    side.files.add_file("/w/a.png", "pixels");

    for (name, expected) in [
        ("/w/a.png", Ok(PictureBytes::new(b"pixels".to_vec()))),
        (
            "/w/gone.png",
            Err(FilesError::Image(
                "cannot show /w/gone.png: no such file".into(),
            )),
        ),
    ] {
        let read = window.read_image(at_host("host", name));
        until(|| side.files.waiting() == 1).await;
        assert_eq!(
            side.files.queries().last(),
            Some(&FilesQuery::ReadImage(at(name)))
        );
        for event in side.files.answer() {
            side.files_events.unbounded_send(event).unwrap();
        }
        assert_eq!(within(read).await.unwrap(), (expected, true));
    }

    assert_eq!(drained(&mut window.files), []);
}

#[tokio::test]
async fn a_picture_that_cannot_be_asked_for_is_told_at_once() {
    let mut host = TestHost::start();
    let (mut window, side) = host.connected(Setup::default()).await;

    let wrong = WrongMachine {
        path: at("/w/a.png"),
        asked: Machine::Host(partitur_core::testing::host("host")),
    };
    let mut read = window.read_image(at("/w/a.png"));
    let refused = (Err(FilesError::WrongMachine(wrong)), true);
    assert_eq!(read.try_recv().unwrap(), refused);

    host.server.dropped().await;
    window.lost().await;
    let mut read = window.read_image(at_host("host", "/w/a.png"));
    let lost = NotConnected(partitur_core::testing::host("host"));
    let refused = (Err(FilesError::NotConnected(lost)), true);
    assert_eq!(read.try_recv().unwrap(), refused);

    assert_eq!(side.files.queries(), []);
    assert_eq!(drained(&mut window.files), []);
}

#[tokio::test]
async fn an_answer_that_is_no_picture_is_told_as_an_error() {
    let host = ScriptedHost::listen();
    let (mut window, connection, _control) = host.connected(Setup::default()).await;
    let picture = || Ok(FilesAnswer::ImageRead(PictureBytes::new(vec![1])));

    for answers in [
        vec![Ok(FilesAnswer::ImageKept("1-a.png".into()))],
        vec![],
        vec![picture(), picture()],
    ] {
        let read = window.read_image(at_host("host", "/w/a.png"));
        let request = FilesRequestId(7);
        let answer = Answer::Files(FilesEvent::Answered { request, answers });
        send_answer(&connection, &answer).await;

        let (told, unlocked) = within(read).await.unwrap();
        assert!(matches!(told, Err(FilesError::Unavailable(_))), "{told:?}");
        assert!(unlocked);
    }

    assert_eq!(drained(&mut window.files), []);
}

#[tokio::test]
async fn a_picture_is_told_before_its_host_is_lost() {
    let mut host = TestHost::start();
    let (mut window, side) = host.connected(Setup::default()).await;
    let mut read = window.read_image(at_host("host", "/w/a.png"));
    until(|| side.files.waiting() == 1).await;

    host.server.dropped().await;
    window.lost().await;

    let lost = FilesError::Unavailable("the connection to host was lost".into());
    assert_eq!(read.try_recv().unwrap(), (Err(lost), true));
    assert_eq!(drained(&mut window.files), []);
}

#[tokio::test]
async fn a_lost_connection_answers_everything_open() {
    const LOST: &str = "the connection to host was lost";
    let mut host = TestHost::start();
    let (mut window, side) = host.connected(Setup::default()).await;
    let [live, opening, closed] = [(); 3].map(|()| SessionId::new());
    open(&mut window, &side, &live, 1).await;
    open(&mut window, &side, &closed, 2).await;
    let _agents = [side.call(&live), side.call(&closed)];
    let calls = [next(&mut window.calls).await, next(&mut window.calls).await];
    window.remote.close_session(closed.clone()).unwrap();
    window.new_session(&opening, 3).unwrap();
    let folder = at_host("host", "/w");
    let queries = vec![GitQuery::Head(folder.clone()), GitQuery::Changes(folder)];
    Git::query(&*window.remote, GitRequestId(4), queries).unwrap();
    window.remote.run(GitRequestId(5), Vec::new()).unwrap();
    let file = FilesQuery::Read(at_host("host", "/w/a"));
    Files::query(&*window.remote, FilesRequestId(6), vec![file.clone(), file]);
    until(|| side.git.waiting() == 2 && side.files.waiting() == 1).await;
    assert!(calls.iter().any(|call| call.reply.is_waiting()));

    host.server.dropped().await;

    // A reason may be missing or not, whatever ended the connection.
    let reason = window.lost().await;
    assert!(reason.starts_with(LOST), "{reason}");
    let lost = || SessionFailure::RequestFailed(LOST.into());
    let mut events = drained(&mut window.backend);
    events.sort_by_key(|event| matches!(event, BackendEvent::RequestFailed { .. }));
    assert_eq!(
        events,
        [
            BackendEvent::SessionClosed {
                session: live.clone(),
                error: lost(),
            },
            BackendEvent::RequestFailed {
                request: RequestId(3),
                session: opening,
                error: lost(),
            },
        ]
    );
    let git_lost = || GitError::Unavailable(LOST.into());
    assert_eq!(
        drained(&mut window.git),
        [
            GitEvent::Answered {
                request: GitRequestId(4),
                answers: vec![Err(git_lost()), Err(git_lost())],
            },
            GitEvent::Ran {
                request: GitRequestId(5),
                done: 0,
                result: Err(git_lost()),
            },
        ]
    );
    let files_lost = || Err(FilesError::Unavailable(LOST.into()));
    assert_eq!(
        drained(&mut window.files),
        [FilesEvent::Answered {
            request: FilesRequestId(6),
            answers: vec![files_lost(), files_lost()],
        }]
    );
    assert!(calls.iter().all(|call| !call.reply.is_waiting()));

    assert_all_refused(&mut window, &live);
}

/// Who reads a picture is the one thing the connection's thread calls that is not its own.
#[tokio::test]
async fn a_panic_while_connected_ends_everything_open_too() {
    const LOST: &str = "the connection to host was lost";
    const FAILED: &str = "the work for the connection failed";
    let host = ScriptedHost::listen();
    let (mut window, connection, _control) = host.connected(Setup::default()).await;
    let session = SessionId::new();
    let (mut lane, _) = live(&mut window, &connection, &session, 1).await;
    let (call, tool) = (CallId(1), list_sessions());
    lane.send(&SessionReport::Call { call, tool }).await;
    let call = next(&mut window.calls).await;
    window.head(2).unwrap();
    let request = FilesRequestId(3);
    let picture = at_host("host", "/w/a.png");
    window
        .remote
        .read_image(request, picture, |_| panic!("secret"));

    let answers = vec![Ok(FilesAnswer::ImageRead(PictureBytes::new(vec![1])))];
    let answer = Answer::Files(FilesEvent::Answered { request, answers });
    send_answer(&connection, &answer).await;

    assert_eq!(window.lost().await, format!("{LOST}: {FAILED}"));
    assert_eq!(
        drained(&mut window.backend),
        [BackendEvent::SessionClosed {
            session: session.clone(),
            error: SessionFailure::RequestFailed(LOST.into()),
        }]
    );
    assert_eq!(
        drained(&mut window.git),
        [GitEvent::Answered {
            request: GitRequestId(2),
            answers: vec![Err(GitError::Unavailable(LOST.into()))],
        }]
    );
    assert!(!call.reply.is_waiting());
    assert_all_refused(&mut window, &session);
    let closed = within(connection.closed()).await;
    assert!(
        matches!(closed, ConnectionError::ApplicationClosed(_)),
        "{closed:?}"
    );
    // Lost is told once: the thread is done and lets go of the channel.
    assert!(within(window.hosts.next()).await.is_none());
}

#[tokio::test]
async fn a_panic_over_one_ending_does_not_keep_the_others_back() {
    let host = ScriptedHost::listen();
    let (mut window, connection, _control) = host.connected(Setup::default()).await;
    let picture = at_host("host", "/w/a.png");
    window
        .remote
        .read_image(FilesRequestId(1), picture, |_| panic!("secret"));
    window.read(2);

    connection.close(0u8.into(), b"");

    let reason = window.lost().await;
    assert!(!reason.contains("secret"), "{reason}");
    let lost = FilesError::Unavailable("the connection to host was lost".into());
    assert_eq!(
        drained(&mut window.files),
        [FilesEvent::Answered {
            request: FilesRequestId(2),
            answers: vec![Err(lost)],
        }]
    );
}

/// Every command says that the host is not connected.
fn assert_all_refused(window: &mut Window, session: &SessionId) {
    let session = || session.clone();
    let remote = &*window.remote;
    let commands = [
        window.new_session(&session(), 7),
        window.load_session(&session(), 8),
        remote.prompt(session(), go()),
        remote.cancel(session()),
        remote.set_config(session(), &ConfigId::new("a"), &ConfigValueId::new("b")),
        remote.respond_permission(session(), PermissionId(1), PermissionAnswer::Cancelled),
        remote.close_session(session()),
    ];
    for refused in commands {
        assert!(not_connected(&refused.unwrap_err()));
    }
    assert!(not_connected(&window.head(9).unwrap_err()));
    let run = remote.run(GitRequestId(10), Vec::new());
    assert!(not_connected(&run.unwrap_err()));
    window.read(11);
    let FilesEvent::Answered { request, answers } = window.files.try_recv().unwrap();
    assert_eq!((request, answers.len()), (FilesRequestId(11), 1));
    assert!(not_connected(answers[0].as_ref().unwrap_err()));
}

#[tokio::test]
async fn dropping_the_host_ends_the_connection_while_a_call_waits() {
    let mut host = TestHost::start();
    let (mut window, side) = host.connected(Setup::default()).await;
    let session = SessionId::new();
    open(&mut window, &side, &session, 1).await;
    let agents = side.call(&session);
    let call = next(&mut window.calls).await;

    // The clones are one connection, which lasts as long as any of them.
    drop(window.remote.clone());
    assert!(call.reply.is_waiting());
    window.remote.cancel(session).unwrap();
    until(|| side.backend.calls().len() == 2).await;

    window.remote.dropped().await;

    // The thread has ended: all it had to tell is told.
    assert!(matches!(
        window.hosts.try_recv(),
        Ok(HostEvent::Lost { .. })
    ));
    assert_eq!(drained(&mut window.backend).len(), 1);
    assert!(!call.reply.is_waiting());
    call.reply.send(Ok("late".into()));
    window.notes.replace([(call.session, "late".into())].into());
    window.html.enable();
    within(side.dropped).await.unwrap();
    assert!(agents.answers().is_empty());
}

#[tokio::test]
async fn a_dropped_host_closes_its_connection() {
    let host = ScriptedHost::listen();
    let (window, connection, _control) = host.connected(Setup::default()).await;

    window.remote.dropped().await;

    let closed = within(connection.closed()).await;
    assert!(
        matches!(&closed, quinn::ConnectionError::ApplicationClosed(close)
            if close.error_code == 0u8.into()),
        "{closed:?}"
    );
}

#[tokio::test]
async fn a_host_can_be_dropped_while_it_is_connecting() {
    let silent = UdpSocket::bind("127.0.0.1:0").unwrap();
    let (_, keys) = hosting();
    let setup = Setup {
        limit: Duration::from_secs(60),
        ..Setup::default()
    };
    let mut window = setup.connect(silent.local_addr().unwrap(), &keys);
    // Changes meanwhile are read once the host is connected.
    window.notes.replace([].into());
    window.html.enable();

    window.remote.dropped().await;

    assert!(matches!(
        window.hosts.try_recv(),
        Ok(HostEvent::Lost { .. })
    ));
}

#[tokio::test]
async fn notes_reach_only_the_sessions_of_that_host() {
    let mut host = TestHost::start();
    let (here, there) = (SessionId::new(), SessionId::new());
    let setup = Setup::default();
    let both = |note: &str| {
        let note = note.to_owned();
        [(here.clone(), note.clone()), (there.clone(), note)].into()
    };
    setup.notes.replace(both("before"));

    let (window, side) = host.connected(setup).await;
    window.new_session(&there, 1).unwrap();
    until(|| side.notes.note(&there).as_deref() == Some("before")).await;
    assert_eq!(side.notes.note(&here), None);

    window.notes.replace(both("after"));
    until(|| side.notes.note(&there).as_deref() == Some("after")).await;
    assert_eq!(side.notes.note(&here), None);
}

#[tokio::test]
async fn a_change_that_concerns_no_session_of_the_host_is_not_sent() {
    let host = ScriptedHost::listen();
    let (window, _connection, mut control) = host.connected(Setup::default()).await;

    window
        .notes
        .replace([(SessionId::new(), "elsewhere".into())].into());
    window.head(1).unwrap();

    let message = control.next::<ToHost>().await;
    assert!(matches!(message, ToHost::GitQuery { .. }), "{message:?}");
}

#[tokio::test]
async fn the_html_offer_reaches_a_host_connected_before_and_after_it() {
    let host = ScriptedHost::listen();
    let html = HtmlOffer::default();
    let setup = || Setup {
        html: html.clone(),
        ..Setup::default()
    };

    let (before, _connection, mut first) = host.connected(setup()).await;
    before.head(1).unwrap();
    // Read first, since a host is told of an offer made while it is being connected as well.
    let is_query = |message: ToHost| matches!(message, ToHost::GitQuery { .. });
    assert!(is_query(first.next().await));
    html.enable();
    let (after, _connection, mut second) = host.connected(setup()).await;
    before.head(2).unwrap();
    after.head(3).unwrap();

    // Each is told once.
    assert_eq!(first.next::<ToHost>().await, ToHost::HtmlOffered);
    assert!(is_query(first.next().await));
    assert_eq!(second.next::<ToHost>().await, ToHost::HtmlOffered);
    assert!(is_query(second.next().await));
}

#[tokio::test]
async fn what_changes_while_connecting_is_told_afterwards() {
    let host = ScriptedHost::listen();
    let mut window = host.connect(Setup::default());
    window
        .notes
        .replace([(SessionId::new(), "elsewhere".into())].into());
    window.html.enable();

    let (_connection, mut control) = host.accept().await;
    greeted(&mut control).await;
    control.send(&Facts(facts())).await;

    window.connected().await;
    assert_eq!(control.next::<ToHost>().await, ToHost::HtmlOffered);
}

/// What ends the connection when a host does it.
#[derive(Debug, Clone, Copy)]
enum Fault {
    EndsControl,
    TellsItsFactsAgain,
    EndsALane,
    SendsAnUnknownReport,
    AnswersNothing,
    AnswersAnotherRequest,
}

#[tokio::test]
async fn a_host_that_breaks_the_rules_is_lost() {
    const NO_MESSAGE: &str = "the host ended a stream without a message";
    const UNREADABLE: &str = "a message cannot be written or read as JSON";
    for (fault, reason) in [
        (Fault::EndsControl, NO_MESSAGE),
        (
            Fault::TellsItsFactsAgain,
            "the host told what it offers twice",
        ),
        (Fault::EndsALane, NO_MESSAGE),
        (Fault::SendsAnUnknownReport, UNREADABLE),
        (Fault::AnswersNothing, NO_MESSAGE),
        (
            Fault::AnswersAnotherRequest,
            "the host sent another answer than it announced",
        ),
    ] {
        let host = ScriptedHost::listen();
        let (mut window, connection, mut control) = host.connected(Setup::default()).await;
        let session = SessionId::new();
        let (mut lane, _) = live(&mut window, &connection, &session, 1).await;

        match fault {
            Fault::EndsControl => control.send.finish().unwrap(),
            Fault::TellsItsFactsAgain => control.send(&Facts(facts())).await,
            Fault::EndsALane => lane.send.finish().unwrap(),
            Fault::SendsAnUnknownReport => {
                lane.send(&serde_json::json!({"Explode": "secret"})).await;
            }
            Fault::AnswersNothing => {
                let mut stream = connection.open_uni().await.unwrap();
                stream.finish().unwrap();
            }
            Fault::AnswersAnotherRequest => {
                for request in [1, 2] {
                    window.head(request).unwrap();
                }
                let answer = Answer::Git(GitEvent::Answered {
                    request: GitRequestId(2),
                    answers: vec![Ok(GitAnswer::Commit("abc".into()))],
                });
                send_answer_as(&connection, &AnswerTo::Git(GitRequestId(1)), &answer).await;
            }
        }

        assert_eq!(
            window.lost().await,
            format!("the connection to host was lost: {reason}"),
            "{fault:?}"
        );
        assert_eq!(drained(&mut window.backend).len(), 1, "{fault:?}");
    }
}

#[tokio::test]
async fn frames_are_written_in_order_until_there_are_no_more() {
    let pair = pair().await;
    let (frames, to_write) = mpsc::unbounded_channel();
    for frame in ["one ", "two ", "three"] {
        frames.send(frame.as_bytes().to_vec()).unwrap();
    }
    drop(frames);
    let (send, _recv) = pair.client.open_bi().await.unwrap();

    within(session::write_frames(send, to_write)).await.unwrap();

    let (_send, mut recv) = accepted(&pair.host).await;
    let written = within(recv.read_to_end(100)).await.unwrap();
    assert_eq!(written, b"one two three");
}

/// A path that is not text cannot be written as JSON.
#[cfg(unix)]
#[tokio::test]
async fn a_request_with_a_path_that_is_not_text_fails() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    const WHY: &str = "the request cannot be sent to host: path contains invalid UTF-8 characters";
    let mut host = TestHost::start();
    let (mut window, side) = host.connected(Setup::default()).await;
    let plain = OsStr::from_bytes(b"/w/\xff");
    let path = at_host("host", plain);
    let session = SessionId::new();

    let setup = SessionSetup::for_role(ToolRole::Plain);
    window
        .remote
        .new_session(RequestId(1), session.clone(), &claude(), &path, setup)
        .unwrap();
    assert_eq!(
        next(&mut window.backend).await,
        BackendEvent::RequestFailed {
            request: RequestId(1),
            session: session.clone(),
            error: SessionFailure::Internal(WHY.into()),
        }
    );

    let queries = vec![GitQuery::Head(path.clone())];
    Git::query(&*window.remote, GitRequestId(2), queries).unwrap();
    assert_eq!(
        next(&mut window.git).await,
        GitEvent::Answered {
            request: GitRequestId(2),
            answers: vec![Err(GitError::Unavailable(WHY.into()))],
        }
    );

    Files::query(
        &*window.remote,
        FilesRequestId(3),
        vec![FilesQuery::Read(path)],
    );
    assert_eq!(
        next(&mut window.files).await,
        FilesEvent::Answered {
            request: FilesRequestId(3),
            answers: vec![Err(FilesError::Unavailable(WHY.into()))],
        }
    );

    let read = window.read_image(at_host("host", OsStr::from_bytes(b"/w/\xff.png")));
    let unsent = Err(FilesError::Unavailable(WHY.into()));
    assert_eq!(within(read).await.unwrap(), (unsent, true));

    open(&mut window, &side, &session, 4).await;
    let link = PromptContent::FileLink { path: plain.into() };
    window.remote.prompt(session.clone(), vec![link]).unwrap();
    assert_eq!(
        next(&mut window.backend).await,
        BackendEvent::Update {
            session,
            update: AgentUpdate::Failed(WHY.into()),
        }
    );
    assert!(side.git.calls().is_empty());
    assert_eq!(side.backend.calls().len(), 1);
}
