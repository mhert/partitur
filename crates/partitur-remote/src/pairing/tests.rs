#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::SystemTime;

use futures::StreamExt;
use partitur_core::{HostEvent, HostLinkId, HtmlOffer, ToolNotes};
use quinn::{ConnectionClose, Endpoint, TransportErrorCode};
use rustls::internal::msgs::codec::Codec;
use rustls::sign::SingleCertAndKey;
use tokio::io::copy;
use tokio::task::{JoinHandle, spawn_blocking};

use super::*;
use crate::access::{PairedClient, PairingOffer};
use crate::client::{HostAddress, RemoteHost};
use crate::code::Proof;
use crate::endpoint::{NOT_PAIRED, listening_with, server_endpoint, server_tls};
use crate::reason::reason;
use crate::test_support::{
    HangingLookUp, Held, Stream, TestClient, TestHost, VERSION, accepted, hosting, leading_to,
    offer_a_code, pair as joined, sinks, typed, within, without_its_key,
};

const NAME: &str = "my client";

/// How long a client waits for a host that speaks the messages itself. A test that goes wrong ends
/// only after that.
const PATIENCE: Duration = Duration::from_secs(10);

const WRONG_CODE: &str =
    r#"the pairing code is wrong; check it, or run "partitur pair" there again"#;

const NO_CODE: &str = "no pairing code is valid there: it was used, is too old, or \
                       \"partitur pair\" was not run; run \"partitur pair\" there";

fn name() -> ClientName {
    NAME.parse().unwrap()
}

fn new_code() -> PairingCode {
    PairingCode::generate().unwrap()
}

/// Pairs `client` with `host`, with the program's own limit.
fn pair_with(
    host: &TestHost,
    client: &Identity,
    code: &PairingCode,
) -> Result<Certificate, PairError> {
    pair(&typed(host.server.address()), client, code, &name())
}

#[track_caller]
fn assert_no_code(paired: Result<Certificate, PairError>) {
    let error = paired.unwrap_err();
    assert!(matches!(error, PairError::NoCode), "{error:?}");
    assert_eq!(error.to_string(), NO_CODE);
}

/// Neither a client nobody knows, whom the host refuses in the handshake, nor one that it lets
/// through finds a code.
#[track_caller]
fn assert_nobody_pairs(host: &TestHost, code: &PairingCode) {
    let kept = host.keys.records.kept().len();
    let stranger = Identity::generate().unwrap();
    assert_no_code(pair_with(host, &stranger, code));
    assert!(!host.keys.access.knows(stranger.certificate()));
    assert_no_code(pair_with(host, &host.keys.client, code));
    assert_eq!(host.keys.records.kept().len(), kept);
}

#[tokio::test]
async fn a_code_pairs_two_computers() {
    let host = TestHost::start();
    host.keys.unpair();
    let client = Identity::generate().unwrap();
    let code = offer_a_code(&host.keys.access);

    let certificate = pair_with(&host, &client, &code).unwrap();

    assert_eq!(certificate, host.keys.host);
    let kept = host.keys.records.kept();
    assert!(
        matches!(kept.as_slice(), [spent, paired]
            if spent.is_spent(&code) && paired.is_client(NAME, client.certificate())),
        "{kept:?}"
    );
    let (sinks, mut told) = sinks();
    let to = HostAddress {
        host: partitur_core::testing::host("host"),
        link: HostLinkId(1),
        address: typed(host.server.address()),
        certificate,
        identity: Arc::new(client),
    };
    let (notes, html) = (ToolNotes::default(), HtmlOffer::default());
    let version = VERSION.parse().unwrap();
    let _remote = Held::new(RemoteHost::connect(to, version, notes, html, sinks).unwrap());
    let heard = within(told.hosts.next()).await.unwrap();
    assert!(matches!(heard, HostEvent::Connected { .. }), "{heard:?}");
}

#[test]
fn a_wrong_code_pairs_nobody() {
    let host = TestHost::start();
    let client = Identity::generate().unwrap();
    let code = offer_a_code(&host.keys.access);

    let error = pair_with(&host, &client, &new_code()).unwrap_err();

    assert!(matches!(error, PairError::WrongCode), "{error:?}");
    assert_eq!(error.to_string(), WRONG_CODE);
    assert!(host.keys.records.kept().is_empty());
    assert!(!host.keys.access.knows(client.certificate()));
    // The code is still good for whoever knows it.
    pair_with(&host, &client, &code).unwrap();
}

#[test]
fn the_sixth_attempt_finds_no_code() {
    let host = TestHost::start();
    let code = offer_a_code(&host.keys.access);
    for _ in 0..5 {
        let stranger = Identity::generate().unwrap();
        let error = pair_with(&host, &stranger, &new_code()).unwrap_err();
        assert!(matches!(error, PairError::WrongCode), "{error:?}");
    }

    assert_nobody_pairs(&host, &code);
}

#[test]
fn an_expired_code_pairs_nobody() {
    let host = TestHost::start();
    let code = new_code();
    let until = SystemTime::now() - Duration::from_secs(1);
    let offer = PairingOffer {
        code: code.clone(),
        until,
    };
    host.keys.access.set_offer(Some(offer));

    assert_nobody_pairs(&host, &code);
}

#[test]
fn a_used_code_pairs_nobody() {
    let host = TestHost::start();
    let code = offer_a_code(&host.keys.access);
    pair_with(&host, &Identity::generate().unwrap(), &code).unwrap();

    assert_nobody_pairs(&host, &code);
}

#[test]
fn a_paired_client_may_pair_again() {
    let host = TestHost::start();
    host.keys.unpair();
    let client = Identity::generate().unwrap();
    let address = typed(host.server.address());
    for name in ["old", "new"] {
        let code = offer_a_code(&host.keys.access);

        pair(&address, &client, &code, &name.parse().unwrap()).unwrap();
    }

    let paired = PairedClient {
        name: "new".parse().unwrap(),
        certificate: client.certificate().clone(),
    };
    assert_eq!(host.keys.access.clients(), [paired]);
}

#[test]
fn pairing_works_inside_a_runtime() {
    let host = TestHost::start();
    let code = offer_a_code(&host.keys.access);
    let certificate = host.keys.host.clone();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();

    let pairing = async move {
        // It ends its own runtime both when it succeeds and when it cannot even begin.
        let client = Identity::generate().unwrap();
        let nowhere = "0.0.0.0".parse().unwrap();
        let error = pair(&nowhere, &client, &code, &name()).unwrap_err();
        assert!(matches!(error, PairError::Unreachable(_)), "{error:?}");
        assert_eq!(
            reason(&error),
            "nothing can be reached at 0.0.0.0: invalid remote address: 0.0.0.0:7411"
        );
        pair_with(&host, &client, &code).unwrap()
    };

    let paired = runtime.block_on(async { within(tokio::spawn(pairing)).await });
    assert_eq!(paired.unwrap(), certificate);
}

/// Lets `client` pair with the host at `address` with `code`, in the background.
fn pairing_at(
    address: NetAddress,
    client: &Arc<Identity>,
    code: &PairingCode,
    limit: Duration,
    resolver: Resolver,
) -> JoinHandle<Result<Certificate, PairError>> {
    let (client, code) = (Arc::clone(client), code.clone());
    spawn_blocking(move || pair_within(&address, &client, &code, &name(), limit, resolver))
}

/// A host's end that speaks the messages itself. It knows no code.
struct FakeHost {
    endpoint: Endpoint,
    certificate: Certificate,
}

impl FakeHost {
    fn start() -> Self {
        let (hosting, keys) = hosting();
        offer_a_code(&hosting.access);
        let endpoint = server_endpoint(hosting.listen, &hosting.identity, hosting.access).unwrap();
        Self {
            endpoint,
            certificate: keys.host,
        }
    }

    fn address(&self) -> SocketAddr {
        self.endpoint.local_addr().unwrap()
    }

    /// Lets `client` pair with this host with `code`, in the background.
    fn paired_by(
        &self,
        client: &Arc<Identity>,
        code: &PairingCode,
        limit: Duration,
    ) -> JoinHandle<Result<Certificate, PairError>> {
        pairing_at(
            typed(self.address()),
            client,
            code,
            limit,
            system_resolver(),
        )
    }

    /// The next client's connection and the stream it opens.
    async fn accept(&self) -> (Connection, Stream) {
        let incoming = within(self.endpoint.accept()).await.unwrap();
        let connection = within(async { incoming.await }).await.unwrap();
        let (send, recv) = accepted(&connection).await;
        (connection, Stream { send, recv })
    }
}

/// The proof of `side`, made of what the two ends of a connection have in common. It is written
/// down here once more, since other versions of Partitur have to come to the same.
fn proof_of(
    side: Side,
    connection: &Connection,
    code: &PairingCode,
    client: &Certificate,
    host: &Certificate,
) -> Proof {
    let mut exporter = [0; 32];
    connection
        .export_keying_material(&mut exporter, b"partitur pairing", b"")
        .unwrap();
    let binding = Binding {
        exporter,
        client: client.fingerprint(),
        host: host.fingerprint(),
    };
    proof(code, side, &binding)
}

/// What an impostor answers with, given the client's own proof.
type Forge<'a> = &'a dyn Fn(&Connection, &Certificate, Proof) -> Proof;

#[tokio::test]
async fn a_host_that_does_not_know_the_code_is_refused() {
    let elsewhere = joined().await;
    let code = new_code();
    let host = FakeHost::start();
    let own = &host.certificate;
    let made_up: Forge =
        &|connection, client, _| proof_of(Side::Host, connection, &new_code(), client, own);
    let sent_back: Forge = &|_, _, clients| clients;
    // As one gets it that asks the real host over a connection of its own.
    let of_another_connection: Forge =
        &|_, client, _| proof_of(Side::Host, &elsewhere.host, &code, client, own);

    for forge in [made_up, sent_back, of_another_connection] {
        let client = Arc::new(Identity::generate().unwrap());
        let pairing = host.paired_by(&client, &code, PATIENCE);
        let (connection, mut stream) = host.accept().await;
        let PairingToHost::ClientProves { proof } = stream.next().await else {
            panic!("not the client's proof");
        };
        let proof = forge(&connection, client.certificate(), proof);

        stream.send(&PairingToClient::HostProves { proof }).await;

        let error = within(pairing).await.unwrap().unwrap_err();
        let address = host.address();
        assert!(
            matches!(error, PairError::NotTheHost { address: ref named } if *named == typed(address)),
            "{error:?}"
        );
        assert_eq!(
            error.to_string(),
            format!(
                "the computer at {address} does not know the pairing code: \
                 it is not the one the code is from"
            )
        );
        // The client has ended the connection and has not said anything more, its name above all.
        let after = within(read::<PairingToHost>(&mut stream.recv, MAX_PAIRING)).await;
        assert!(!matches!(after, Ok(Some(_))), "{after:?}");
        let closed = within(connection.closed()).await;
        assert!(
            matches!(closed, ConnectionError::ApplicationClosed(_)),
            "{closed:?}"
        );
    }
}

/// Pins what is hashed and in which order the messages come, against the program's own client.
#[tokio::test]
async fn a_client_pairs_with_whoever_proves_the_code() {
    let (host, code) = (FakeHost::start(), new_code());
    let client = Arc::new(Identity::generate().unwrap());
    let own = &host.certificate;

    let pairing = host.paired_by(&client, &code, PATIENCE);
    let (connection, mut stream) = host.accept().await;
    let binding = binding(&connection, client.certificate(), own).unwrap();
    let PairingToHost::ClientProves { proof } = stream.next().await else {
        panic!("not the client's proof");
    };
    assert!(proves(&code, Side::Client, &binding, &proof));
    let proof = proof_of(Side::Host, &connection, &code, client.certificate(), own);
    stream.send(&PairingToClient::HostProves { proof }).await;
    let PairingToHost::ClientIs { name } = stream.next().await else {
        panic!("not the client's name");
    };
    assert_eq!(name, NAME);
    stream.send(&PairingToClient::Remembered).await;

    assert_eq!(within(pairing).await.unwrap().unwrap(), *own);
}

#[tokio::test]
async fn a_go_between_is_refused_by_both_sides() {
    let host = TestHost::start();
    let code = offer_a_code(&host.keys.access);
    let between = FakeHost::start();
    let shown_to_host = Identity::generate().unwrap();
    let client = Arc::new(Identity::generate().unwrap());

    let pairing = between.paired_by(&client, &code, PATIENCE);
    let (_with_client, mut to_client) = between.accept().await;
    let address = host.server.address();
    let with_host = TestClient::pairing(address, &host.keys.host, &shown_to_host).await;
    let with_host = with_host.unwrap().connection;
    let (mut send, mut recv) = with_host.open_bi().await.unwrap();
    // Both end when either side has had enough.
    let _ = within(async {
        tokio::join!(
            copy(&mut to_client.recv, &mut send),
            copy(&mut recv, &mut to_client.send)
        )
    })
    .await;

    let error = within(pairing).await.unwrap().unwrap_err();
    assert!(matches!(error, PairError::WrongCode), "{error:?}");
    assert!(host.keys.records.kept().is_empty());
    for nobody in [&client, &shown_to_host] {
        assert!(!host.keys.access.knows(nobody.certificate()));
    }
}

/// What a host may answer the first and the second message with, and what it may not.
#[tokio::test]
async fn an_answer_out_of_its_order_is_unexpected() {
    let (host, code) = (FakeHost::start(), new_code());
    let client = Arc::new(Identity::generate().unwrap());
    let own = &host.certificate;
    let refused = |refusal| PairingToClient::Refused(refusal);

    for (proven, answer, expected) in [
        (false, PairingToClient::Remembered, "Unexpected"),
        (false, refused(PairingRefusal::WrongCode), "WrongCode"),
        (false, refused(PairingRefusal::NoCode), "NoCode"),
        (
            false,
            refused(PairingRefusal::NotRemembered),
            "NotRemembered",
        ),
        (
            true,
            refused(PairingRefusal::NotRemembered),
            "NotRemembered",
        ),
        (true, refused(PairingRefusal::WrongCode), "Unexpected"),
        (true, refused(PairingRefusal::NoCode), "Unexpected"),
    ] {
        let pairing = host.paired_by(&client, &code, PATIENCE);
        let (connection, mut stream) = host.accept().await;
        let _: PairingToHost = stream.next().await;
        if proven {
            let proof = proof_of(Side::Host, &connection, &code, client.certificate(), own);
            stream.send(&PairingToClient::HostProves { proof }).await;
            let _: PairingToHost = stream.next().await;
        }

        stream.send(&answer).await;

        let error = within(pairing).await.unwrap().unwrap_err();
        let shown = format!("{error:?}");
        assert!(shown.starts_with(expected), "{proven} {answer:?}: {shown}");
    }
}

/// What `host` sends as its first answer, and why the client then gives up.
async fn answered_with(host: &FakeHost, bytes: &[u8]) -> PairError {
    let client = Arc::new(Identity::generate().unwrap());
    let pairing = host.paired_by(&client, &new_code(), PATIENCE);
    let (_connection, mut stream) = host.accept().await;
    let _: PairingToHost = stream.next().await;
    within(stream.send.write_all(bytes)).await.unwrap();
    stream.send.finish().unwrap();
    within(pairing).await.unwrap().unwrap_err()
}

#[tokio::test]
async fn an_answer_that_is_too_large_or_unknown_is_unexpected() {
    let host = FakeHost::start();
    let unknown = br#"{"Explode":1}"#;
    let unknown = [
        &u32::try_from(unknown.len()).unwrap().to_be_bytes()[..],
        unknown,
    ]
    .concat();
    let too_large = 1025_u32.to_be_bytes();
    // It is refused for its size, whatever it holds.
    let mut padded = br#"{"Refused":"NoCode"}"#.to_vec();
    padded.resize(1025, b' ');
    let padded = [&too_large[..], &padded].concat();

    for bytes in [&unknown[..], &padded, b""] {
        let error = answered_with(&host, bytes).await;

        let address = host.address();
        assert!(
            matches!(error, PairError::Unexpected { address: ref named } if *named == typed(address)),
            "{error:?}"
        );
        assert_eq!(
            error.to_string(),
            format!("the computer at {address} does not follow the pairing")
        );
    }
}

#[tokio::test]
async fn a_host_that_goes_is_a_lost_connection() {
    let host = FakeHost::start();
    // Whoever answers has not shown who it is, so its words are not for the user.
    for (code, words) in [(0_u32, "call 0800 now"), (7, "")] {
        let client = Arc::new(Identity::generate().unwrap());
        let pairing = host.paired_by(&client, &new_code(), PATIENCE);
        let (connection, mut stream) = host.accept().await;
        let _: PairingToHost = stream.next().await;

        connection.close(code.into(), words.as_bytes());

        let error = within(pairing).await.unwrap().unwrap_err();
        let address = host.address();
        assert_eq!(
            error.to_string(),
            format!("the connection to {address} was lost")
        );
        let PairError::Connection {
            address: named,
            error: ConnectionError::ApplicationClosed(closed),
        } = error
        else {
            panic!("not lost: {error:?}");
        };
        assert_eq!((named, closed.error_code), (typed(address), code.into()));
        assert!(closed.reason.is_empty());
    }
}

#[test]
fn how_a_connection_was_refused_is_told_without_its_words() {
    let address = &"host".parse().unwrap();
    let closed = |error_code| {
        ConnectionError::ConnectionClosed(ConnectionClose {
            error_code,
            frame_type: None,
            reason: b"call 0800 now".to_vec().into(),
        })
    };

    let full = lost(address, closed(TransportErrorCode::CONNECTION_REFUSED));
    assert!(
        matches!(&full, PairError::Connection { error: ConnectionError::ConnectionClosed(close), .. }
            if close.reason.is_empty()
                && close.error_code == TransportErrorCode::CONNECTION_REFUSED),
        "{full:?}"
    );
    // The TLS alert `access_denied`, with which a host refuses a certificate.
    let denied = lost(address, closed(TransportErrorCode::crypto(49)));
    assert!(matches!(denied, PairError::NoCode), "{denied:?}");
}

#[test]
fn a_signature_of_tls_1_2_is_refused() {
    let certificate = Identity::generate().unwrap().certificate().clone();
    // The scheme ECDSA with P-256, and a signature of no bytes.
    let signed = DigitallySignedStruct::read_bytes(&[4, 3, 0, 0]).unwrap();
    let shown = certificate.as_der().to_vec().into();

    let refused = AnyHost::new().verify_tls12_signature(b"", &shown, &signed);

    assert_eq!(refused.unwrap_err(), only_tls13());
}

#[tokio::test]
async fn a_host_that_says_not_paired_has_no_code() {
    let host = FakeHost::start();
    let client = Arc::new(Identity::generate().unwrap());
    let pairing = host.paired_by(&client, &new_code(), PATIENCE);
    let (connection, _stream) = host.accept().await;

    connection.close(NOT_PAIRED, b"");

    assert_no_code(within(pairing).await.unwrap());
}

#[tokio::test]
async fn a_certificate_without_its_key_is_refused() {
    let (hosting, keys) = hosting();
    offer_a_code(&hosting.access);
    let mut tls = server_tls(&hosting.identity, hosting.access).unwrap();
    tls.cert_resolver = Arc::new(SingleCertAndKey::from(without_its_key(&keys.host)));
    let impostor = FakeHost {
        endpoint: listening_with(hosting.listen, tls).unwrap(),
        certificate: keys.host,
    };

    let pairing = impostor.paired_by(&keys.client, &new_code(), PATIENCE);
    let refused = within(async { impostor.endpoint.accept().await.unwrap().await }).await;

    assert!(refused.is_err());
    let error = within(pairing).await.unwrap().unwrap_err();
    assert!(
        matches!(&error, PairError::Connection { error: ConnectionError::TransportError(why), .. }
            if why.to_string().contains("BadSignature")),
        "{error:?}"
    );
}

/// Neither an address where nothing answers nor a host that says nothing more holds up a pairing.
#[tokio::test]
async fn a_silent_host_is_not_waited_for() {
    let limit = Duration::from_millis(500);
    let client = Arc::new(Identity::generate().unwrap());
    let swallows = UdpSocket::bind("127.0.0.1:0").unwrap();
    let nobody = swallows.local_addr().unwrap();
    let pairing = pairing_at(
        typed(nobody),
        &client,
        &new_code(),
        limit,
        system_resolver(),
    );
    let host = FakeHost::start();
    // Long enough for the handshake on a busy machine, which the host's end needs to see.
    let quiet = host.paired_by(&client, &new_code(), Duration::from_secs(3));
    let _open = host.accept().await;

    for (pairing, silent) in [(pairing, nobody), (quiet, host.address())] {
        let error = within(pairing).await.unwrap().unwrap_err();

        assert!(
            matches!(error, PairError::NoAnswer { address: ref named } if *named == typed(silent)),
            "{error:?}"
        );
        assert_eq!(
            error.to_string(),
            format!(
                "the computer does not answer at {silent}; check that \"partitur serve\" runs \
                 there and that the network lets UDP through"
            )
        );
    }
}

/// The address that the tests of several addresses type.
fn the_host() -> NetAddress {
    "host.test".parse().unwrap()
}

#[tokio::test]
async fn a_code_goes_past_the_addresses_where_nothing_answers() {
    let host = TestHost::start();
    let client = Arc::new(Identity::generate().unwrap());
    let code = offer_a_code(&host.keys.access);
    let swallows = UdpSocket::bind("127.0.0.1:0").unwrap();
    let resolver = leading_to(&[
        "0.0.0.0:7411".parse().unwrap(),
        swallows.local_addr().unwrap(),
        host.server.address(),
    ]);

    let paired = pairing_at(the_host(), &client, &code, PATIENCE, resolver);

    assert_eq!(within(paired).await.unwrap().unwrap(), host.keys.host);
}

/// A code may be guessed only five times and works once.
#[tokio::test]
async fn a_code_is_shown_to_the_first_that_answers_alone() {
    let real = TestHost::start();
    real.keys.unpair();
    let code = offer_a_code(&real.keys.access);
    let (of_another_code, without_a_code) = (TestHost::start(), TestHost::start());
    offer_a_code(&of_another_code.keys.access);
    let silent = FakeHost::start();
    let expected = [
        (of_another_code.server.address(), "WrongCode"),
        // It refuses the client in the handshake or right after it.
        (without_a_code.server.address(), "NoCode"),
        (silent.address(), "NoAnswer"),
    ];

    for (first, expected) in expected {
        let client = Arc::new(Identity::generate().unwrap());
        let resolver = leading_to(&[first, real.server.address()]);
        let limit = Duration::from_secs(4);
        let pairing = pairing_at(the_host(), &client, &code, limit, resolver);
        // Takes the proof and says nothing, for longer than a silent address is waited for.
        let _open = match expected {
            "NoAnswer" => Some(silent.accept().await),
            _ => None,
        };

        let error = within(pairing).await.unwrap().unwrap_err();

        let shown = format!("{error:?}");
        assert!(shown.starts_with(expected), "{expected}: {shown}");
        assert!(!real.keys.access.knows(client.certificate()));
    }
    assert!(real.keys.records.kept().is_empty());
}

#[tokio::test]
async fn silence_says_more_than_an_address_that_is_none() {
    let client = Arc::new(Identity::generate().unwrap());
    let swallows = UdpSocket::bind("127.0.0.1:0").unwrap();
    let (none, silent) = (
        "0.0.0.0:7411".parse().unwrap(),
        swallows.local_addr().unwrap(),
    );
    let pairing = |addresses: &[SocketAddr], limit| {
        let resolver = leading_to(addresses);
        pairing_at(the_host(), &client, &new_code(), limit, resolver)
    };
    let first = pairing(&[none, silent], Duration::from_millis(500));
    let last = pairing(&[silent, none], PATIENCE);

    for pairing in [first, last] {
        let error = within(pairing).await.unwrap().unwrap_err();
        assert!(matches!(error, PairError::NoAnswer { .. }), "{error:?}");
        assert!(error.to_string().contains("answer at host.test; "));
    }
}

/// The time for the look-up is a part of the whole, also when the resolver cannot be stopped.
#[tokio::test]
async fn a_look_up_that_hangs_does_not_hold_up_a_pairing() {
    let client = Arc::new(Identity::generate().unwrap());
    let (resolver, look_up) = HangingLookUp::new();
    let limit = Duration::from_millis(200);

    let pairing = pairing_at(the_host(), &client, &new_code(), limit, resolver);

    let error = within(pairing).await.unwrap().unwrap_err();
    assert_eq!(reason(&error), "cannot look up host.test: timed out");
    assert!(look_up.has_begun());
}

#[test]
fn a_pairing_has_thirty_seconds() {
    assert_eq!(LIMIT, Duration::from_secs(30));
}

#[test]
fn a_panic_is_a_pairing_that_failed() {
    let failed = on_its_own_thread::<()>(|| {
        // Unlike `panic!`, this prints nothing.
        std::panic::resume_unwind(Box::new(()));
    });

    let error = failed.unwrap_err();
    assert!(matches!(error, PairError::Failed), "{error:?}");
    assert_eq!(error.to_string(), "the pairing ended unexpectedly");
}

/// The two ends of a connection agree on what a proof is bound to, and nobody else has it.
#[tokio::test]
async fn a_binding_is_that_of_one_connection() {
    let (one, other) = (joined().await, joined().await);
    let (client, host) = (one.keys.client.certificate(), &one.keys.host);
    let bound = |connection| binding(connection, client, host).unwrap();

    let ours = bound(&one.client);

    assert_eq!(ours.exporter, bound(&one.host).exporter);
    assert_ne!(ours.exporter, bound(&other.client).exporter);
    assert_ne!(ours.exporter, [0; 32]);
    assert_eq!(ours.client, client.fingerprint());
    assert_eq!(ours.host, host.fingerprint());
}

/// The errors that carry one of the system's or of QUIC's, one of them with words that whoever
/// answers chose.
#[tokio::test]
async fn no_error_shows_the_code() {
    let (host, code) = (FakeHost::start(), new_code());
    let client = Arc::new(Identity::generate().unwrap());
    let pairing = host.paired_by(&client, &code, PATIENCE);
    let (connection, mut stream) = host.accept().await;
    let _: PairingToHost = stream.next().await;
    connection.close(0u8.into(), code.to_string().as_bytes());
    let lost = within(pairing).await.unwrap().unwrap_err();
    let nowhere = "0.0.0.0".parse().unwrap();
    let unusable = pairing_at(nowhere, &client, &code, PATIENCE, system_resolver());
    let unusable = within(unusable).await.unwrap().unwrap_err();
    assert!(matches!(lost, PairError::Connection { .. }), "{lost:?}");
    assert!(
        matches!(unusable, PairError::Unreachable(_)),
        "{unusable:?}"
    );

    for error in [lost, unusable] {
        let shown = format!("{error:?} {}", reason(&error));
        // `Debug` shows words as the bytes they are.
        let bytes = format!("{:?}", code.to_string().as_bytes());
        for text in [code.to_string(), code.to_string().replace('-', ""), bytes] {
            assert!(!shown.contains(text.trim_matches(['[', ']'])), "{shown}");
        }
    }
}

#[test]
fn a_host_that_cannot_keep_it_is_named_as_the_cause() {
    assert_eq!(
        PairError::NotRemembered.to_string(),
        "the other computer could not keep the pairing; \
         see the log of \"partitur serve\" there, and pair again with a new code"
    );
}
