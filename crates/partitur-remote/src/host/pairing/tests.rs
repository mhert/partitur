#![allow(clippy::unwrap_used, clippy::panic)]

use std::io;
use std::net::SocketAddr;
use std::sync::mpsc;
use std::time::Duration;

use quinn::ConnectionError;
use quinn::crypto::rustls::QuicClientConfig;
use tokio::sync::oneshot;

use super::*;
use crate::code::{PairingCode, Side, proof, proves};
use crate::endpoint::{SERVER_NAME, host_tls};
use crate::host::{HostPorts, Limits, Server};
use crate::identity::Identity;
use crate::test_support::{
    Held, Kept, Keys, Stream, TestClient, capture_the_log, dropping, endpoint_trusting, hosting,
    logged, offer_a_code, until, within,
};

/// A host that offers a code, and knows a client that has nothing to do with it.
struct Host {
    server: Server,
    keys: Keys,
    code: PairingCode,
}

impl Host {
    fn start() -> Self {
        Self::with_limits(Limits::default())
    }

    /// One whose deadline no test reaches, so that a connection it ends was ended for what was
    /// said on it.
    fn without_a_deadline() -> Self {
        Self::with_limits(Limits {
            hello: Duration::from_secs(3600),
            ..Limits::default()
        })
    }

    fn with_limits(limits: Limits) -> Self {
        let (hosting, keys) = hosting();
        let nobody_works = || Err::<HostPorts, _>(io::Error::other("nobody works here"));
        let server = Server::start_within(hosting, nobody_works, limits).unwrap();
        let code = offer_a_code(&keys.access);
        Self { server, keys, code }
    }

    /// Connects a client nobody knows, to pair.
    async fn stranger(&self) -> Client {
        self.try_stranger().await.unwrap()
    }

    async fn try_stranger(&self) -> Result<Client, ConnectionError> {
        let identity = Identity::generate().unwrap();
        let client = TestClient::pairing(self.server.address(), &self.keys.host, &identity).await?;
        Ok(self.speaking(client.connection, identity).await)
    }

    async fn speaking(&self, connection: Connection, identity: Identity) -> Client {
        let (send, recv) = within(connection.open_bi()).await.unwrap();
        let host = &self.keys.host;
        Client {
            binding: binding(&connection, identity.certificate(), host).unwrap(),
            identity,
            connection,
            stream: Stream { send, recv },
        }
    }

    fn kept(&self) -> Vec<Kept> {
        self.keys.records.kept()
    }

    /// Whether all that was kept is that the code is spent.
    fn kept_the_code_alone(&self) -> bool {
        matches!(self.kept().as_slice(), [spent] if spent.is_spent(&self.code))
    }
}

/// A client that speaks the messages itself.
struct Client {
    connection: Connection,
    stream: Stream,
    identity: Identity,
    binding: Binding,
}

impl Client {
    async fn proves(&mut self, code: &PairingCode) {
        let proof = proof(code, Side::Client, &self.binding);
        self.stream
            .send(&PairingToHost::ClientProves { proof })
            .await;
    }

    async fn is_called(&mut self, name: &str) {
        let name = name.to_owned();
        self.stream.send(&PairingToHost::ClientIs { name }).await;
    }

    async fn refused(&mut self) -> PairingRefusal {
        match self.stream.next().await {
            PairingToClient::Refused(refusal) => refusal,
            other => panic!("not refused: {other:?}"),
        }
    }

    /// Takes the host's proof, which has to be right.
    async fn host_proves(&mut self, code: &PairingCode) {
        let PairingToClient::HostProves { proof } = self.stream.next().await else {
            panic!("not the host's proof");
        };
        assert!(proves(code, Side::Host, &self.binding, &proof));
    }

    /// Waits until the host has ended the connection. It says nothing about why.
    async fn let_go(&self) {
        let_go(&self.connection).await;
    }

    /// How many frames with a message have come.
    fn heard(&self) -> u64 {
        self.connection.stats().frame_rx.stream
    }
}

/// Waits until the host has ended `connection`. It says nothing about why.
async fn let_go(connection: &Connection) {
    let closed = within(connection.closed()).await;
    match &closed {
        ConnectionError::ApplicationClosed(close) => {
            assert_eq!(close.error_code, 0_u32.into());
            assert!(close.reason.is_empty(), "{closed:?}");
        }
        // The one packet that says so may be lost on a busy machine.
        ConnectionError::Reset => {}
        _ => panic!("not closed by the host: {closed:?}"),
    }
}

fn wrong_code() -> PairingCode {
    PairingCode::generate().unwrap()
}

fn full_disk() -> RecordsError {
    RecordsError::new(io::Error::other("no space left"))
}

/// `body` behind the length it has.
fn framed(body: &[u8]) -> Vec<u8> {
    let length = u32::try_from(body.len()).unwrap();
    [&length.to_be_bytes()[..], body].concat()
}

#[tokio::test]
async fn a_client_that_knows_the_code_is_kept() {
    let host = Host::start();
    let mut client = host.stranger().await;

    client.proves(&host.code).await;
    client.host_proves(&host.code).await;
    // Whatever the disk does, the code was spent before the host's proof went out.
    assert!(host.kept_the_code_alone());
    assert!(!host.keys.access.knows(client.identity.certificate()));
    client.is_called("  my client ").await;

    let remembered: PairingToClient = client.stream.next().await;
    assert!(matches!(remembered, PairingToClient::Remembered));
    assert!(host.keys.access.knows(client.identity.certificate()));
    let kept = host.kept();
    assert!(
        matches!(kept.as_slice(), [_, paired]
            if paired.is_client("my client", client.identity.certificate())),
        "{kept:?}"
    );
    client.let_go().await;
}

/// Without the last one a restarted host would offer the code again, with all its guesses.
#[tokio::test]
async fn five_wrong_codes_are_kept() {
    capture_the_log();
    let why = "no space left for the guessed code";
    for disk_is_full in [false, true] {
        let host = Host::start();
        let (asked, spent) = mpsc::channel();
        host.keys.records.ask(move |kept| {
            asked.send(kept.clone()).unwrap();
            if disk_is_full {
                Err(RecordsError::new(io::Error::other(why)))
            } else {
                Ok(())
            }
        });
        for guess in 1..=5 {
            let mut client = host.stranger().await;
            client.proves(&wrong_code()).await;
            assert_eq!(client.refused().await, PairingRefusal::WrongCode);
            // Asked for before the answer went out.
            let asked = spent.try_recv();
            assert_eq!(asked.is_ok(), guess == 5, "{asked:?}");
            assert!(asked.is_err() || asked.unwrap().is_spent(&host.code));
            client.let_go().await;
        }

        // It is spent for this host, whether that could be kept or not.
        let known = &host.keys.client;
        let again = TestClient::pairing(host.server.address(), &host.keys.host, known).await;
        let known = Identity::from_parts(known.certificate().clone(), known.key_der().to_vec());
        let again = again.unwrap().connection;
        let mut again = host.speaking(again, known.unwrap()).await;
        again.proves(&host.code).await;
        assert_eq!(again.refused().await, PairingRefusal::NoCode);
        assert_eq!(host.kept_the_code_alone(), !disk_is_full);
    }
    // The client was not told, so the log has to.
    let lines = logged(why);
    assert!(
        matches!(lines.as_slice(), [line] if line.contains("ERROR")
            && line.contains("the pairings cannot be read or kept: ")),
        "{lines:?}"
    );
}

#[tokio::test]
async fn a_client_that_cannot_be_remembered_is_not_paired() {
    capture_the_log();
    let host = Host::start();
    let why = "no space left for the client";
    host.keys.records.ask(move |kept| match kept {
        Kept::Spent(_) => Ok(()),
        Kept::Client(_) => Err(RecordsError::new(io::Error::other(why))),
    });
    let mut client = host.stranger().await;
    client.proves(&host.code).await;
    client.host_proves(&host.code).await;
    client.is_called("client").await;

    assert_eq!(client.refused().await, PairingRefusal::NotRemembered);
    client.let_go().await;
    assert!(!host.keys.access.knows(client.identity.certificate()));
    assert!(host.kept_the_code_alone());
    let lines = logged(why);
    assert!(
        matches!(lines.as_slice(), [line] if line.contains("ERROR")
            && line.contains("the pairings cannot be read or kept: ")),
        "{lines:?}"
    );
}

/// A code that may come back after a restart must not have paired anybody.
#[tokio::test]
async fn without_a_note_that_the_code_is_spent_the_host_proves_nothing() {
    let failing: fn(&Kept) -> Result<(), RecordsError> = |_| Err(full_disk());
    // Unlike `panic!`, this prints nothing.
    let panicking: fn(&Kept) -> _ = |_| std::panic::resume_unwind(Box::new(()));

    for hook in [failing, panicking] {
        let host = Host::start();
        host.keys.records.ask(hook);
        let mut client = host.stranger().await;
        client.proves(&host.code).await;

        // The first that it hears, so no proof came before.
        assert_eq!(client.refused().await, PairingRefusal::NotRemembered);
        client.let_go().await;
        assert!(!host.keys.access.knows(client.identity.certificate()));
        assert!(host.kept().is_empty());
        assert!(!host.keys.access.takes_codes(SystemTime::now()));
    }
}

#[tokio::test]
async fn a_stranger_who_pairs_slowly_is_let_go() {
    let host = Host::with_limits(Limits {
        hello: Duration::from_secs(1),
        ..Limits::default()
    });
    let mut silent = host.stranger().await;
    // Half a message, or the host would not know of the stream.
    within(silent.stream.send.write_all(&[0])).await.unwrap();
    let mut slow = host.stranger().await;
    slow.proves(&host.code).await;
    slow.host_proves(&host.code).await;
    // One that opens no stream at all. The slow one has spent the code, which lets no stranger in.
    offer_a_code(&host.keys.access);
    let identity = Identity::generate().unwrap();
    let mute = TestClient::pairing(host.server.address(), &host.keys.host, &identity).await;
    let mute = mute.unwrap().connection;

    silent.let_go().await;
    slow.let_go().await;
    let_go(&mute).await;

    assert!(host.kept_the_code_alone());
    assert!(!host.keys.access.knows(slow.identity.certificate()));
}

/// One that lets the host send nothing would hold up its answers for ever.
#[tokio::test]
async fn a_client_that_takes_nothing_is_let_go() {
    let host = Host::with_limits(Limits {
        hello: Duration::from_secs(1),
        ..Limits::default()
    });
    let address = host.server.address();
    // The one is owed a proof and the other a refusal.
    for code in [host.code.clone(), wrong_code()] {
        let code_is_right = code.is_same(&host.code);
        offer_again(&host);
        let identity = Identity::generate().unwrap();
        let connection = taking_nothing(address, &host.keys, &identity).await;
        let mut client = host.speaking(connection, identity).await;

        client.proves(&code).await;

        client.let_go().await;
        assert_eq!(client.heard(), 0);
        assert_eq!(host.kept().len(), usize::from(code_is_right));
        host.keys.records.forget_all();
    }
}

/// Makes sure that strangers get in, whatever was spent.
fn offer_again(host: &Host) {
    if !host.keys.access.takes_codes(SystemTime::now()) {
        offer_a_code(&host.keys.access);
    }
}

/// A connection to pair over, of a client that lets the host send no byte of a message.
async fn taking_nothing(address: SocketAddr, keys: &Keys, identity: &Identity) -> Connection {
    let mut tls = host_tls(&keys.host, identity).unwrap();
    tls.alpn_protocols = vec![b"partitur-pairing-1".to_vec()];
    let tls = QuicClientConfig::try_from(tls).unwrap();
    let mut config = quinn::ClientConfig::new(Arc::new(tls));
    let mut transport = quinn::TransportConfig::default();
    transport.stream_receive_window(0_u32.into());
    config.transport_config(Arc::new(transport));
    let endpoint = endpoint_trusting(address, &keys.host, identity);
    let connecting = endpoint.connect_with(config, address, SERVER_NAME).unwrap();
    within(connecting).await.unwrap()
}

/// None of these is a guess, and none is kept.
#[tokio::test]
async fn a_pairing_message_is_small() {
    let host = Host::without_a_deadline();
    let mut too_large = 1025_u32.to_be_bytes().to_vec();
    too_large.push(b'{');
    let unknown = framed(br#"{"Explode":1}"#);
    let no_proof = framed(br#"{"ClientProves":{"proof":[1,2,3]}}"#);
    // Before anything is proved.
    let too_early = framed(br#"{"ClientIs":{"name":"client"}}"#);
    for message in [too_large, unknown, no_proof, too_early] {
        let mut client = host.stranger().await;

        within(client.stream.send.write_all(&message))
            .await
            .unwrap();

        client.let_go().await;
        assert_eq!(client.heard(), 0);
    }
    let mut client = host.stranger().await;
    client.stream.send.finish().unwrap();
    client.let_go().await;
    assert!(host.kept().is_empty());

    // All five guesses are left.
    for _ in 0..4 {
        let mut client = host.stranger().await;
        client.proves(&wrong_code()).await;
        assert_eq!(client.refused().await, PairingRefusal::WrongCode);
    }
    let mut client = host.stranger().await;
    client.proves(&host.code).await;
    client.host_proves(&host.code).await;
}

/// A name of `size` bytes as a message, padded with spaces, which do not count.
fn name_of(size: usize) -> Vec<u8> {
    let empty = br#"{"ClientIs":{"name":"x"}}"#.len();
    let name = format!("{}x", " ".repeat(size - empty));
    framed(format!(r#"{{"ClientIs":{{"name":"{name}"}}}}"#).as_bytes())
}

#[tokio::test]
async fn a_name_that_cannot_be_used_ends_the_pairing() {
    let host = Host::without_a_deadline();
    let long = "x".repeat(65);
    for name in ["", "two\nlines", "red\u{1b}[31m", "\u{202e}potpal", &long] {
        let code = offer_a_code(&host.keys.access);
        let mut client = host.stranger().await;
        client.proves(&code).await;
        client.host_proves(&code).await;

        client.is_called(name).await;

        client.let_go().await;
        assert!(!host.keys.access.knows(client.identity.certificate()));
        assert!(
            matches!(host.kept().last(), Some(Kept::Spent(_))),
            "{name:?}"
        );
    }

    // So does another proof in place of the name, and a message that is a byte too long.
    let again = |client: &Client, code: &PairingCode| {
        let proof = proof(code, Side::Client, &client.binding);
        framed(&serde_json::to_vec(&PairingToHost::ClientProves { proof }).unwrap())
    };
    for (message, paired) in [
        (None, false),
        (Some(name_of(1025)), false),
        (Some(name_of(1024)), true),
    ] {
        let code = offer_a_code(&host.keys.access);
        let mut client = host.stranger().await;
        client.proves(&code).await;
        client.host_proves(&code).await;
        let message = message.unwrap_or_else(|| again(&client, &code));

        within(client.stream.send.write_all(&message))
            .await
            .unwrap();

        client.let_go().await;
        let certificate = client.identity.certificate();
        assert_eq!(host.keys.access.knows(certificate), paired);
        let kept = host.kept();
        assert_eq!(kept.last().unwrap().is_client("x", certificate), paired);
    }
}

#[tokio::test]
async fn a_pairing_keeps_its_place_until_it_ends() {
    let host = Host::with_limits(Limits {
        hello: Duration::from_secs(3600),
        arriving: 1,
        ..Limits::default()
    });
    let mut client = host.stranger().await;
    client.proves(&wrong_code()).await;
    assert_eq!(client.refused().await, PairingRefusal::WrongCode);
    client.let_go().await;
    let first = within(async {
        loop {
            if let Ok(client) = host.try_stranger().await {
                return client;
            }
        }
    });
    let mut first = first.await;
    first.proves(&host.code).await;
    first.host_proves(&host.code).await;

    // It could go on for an hour, and until then nobody else arrives.
    offer_a_code(&host.keys.access);
    assert!(host.try_stranger().await.is_err());

    first.is_called("client").await;
    let remembered: PairingToClient = first.stream.next().await;
    assert!(matches!(remembered, PairingToClient::Remembered));
}

/// What was begun is on the disk before the host is gone, and nothing is begun after that.
#[tokio::test]
async fn a_server_that_is_dropped_waits_for_what_is_being_kept() {
    for at_the_client in [false, true] {
        let host = Host::start();
        let (asked, begun) = oneshot::channel();
        let asked = std::sync::Mutex::new(Some(asked));
        let (go_on, gone) = mpsc::channel::<()>();
        host.keys.records.ask(move |kept| {
            if matches!(kept, Kept::Client(_)) == at_the_client {
                asked.lock().unwrap().take().unwrap().send(()).unwrap();
                gone.recv().unwrap();
            }
            Ok(())
        });
        let mut client = host.stranger().await;
        client.proves(&host.code).await;
        if at_the_client {
            client.host_proves(&host.code).await;
            client.is_called("client").await;
        }
        within(begun).await.unwrap();

        let mut dropped = dropping(host.server);

        // The client hears of the end at once.
        let closed = within(client.connection.closed()).await;
        assert!(
            closed.to_string().contains("the host stopped"),
            "{closed:?}"
        );
        assert!(dropped.try_recv().is_err());
        go_on.send(()).unwrap();
        within(dropped).await.unwrap();
        let kept = host.keys.records.kept();
        assert_eq!(kept.len(), if at_the_client { 2 } else { 1 }, "{kept:?}");
    }
}

#[tokio::test]
async fn a_server_that_is_dropped_does_not_wait_for_a_pairing_client() {
    let host = Host::with_limits(Limits {
        hello: Duration::from_secs(3600),
        ..Limits::default()
    });
    let mut client = host.stranger().await;
    client.proves(&host.code).await;
    client.host_proves(&host.code).await;

    Held::new(host.server).dropped().await;

    within(client.connection.closed()).await;
}

/// The log names a client by its fingerprint, and holds nothing that helps to pair.
#[tokio::test]
async fn the_log_tells_who_paired_but_no_code() {
    capture_the_log();
    let host = Host::start();
    let mut wrong = host.stranger().await;
    let guess = wrong_code();
    wrong.proves(&guess).await;
    wrong.refused().await;
    let mut early = host.stranger().await;
    early.is_called("client").await;
    early.let_go().await;
    let mut client = host.stranger().await;
    client.proves(&host.code).await;
    client.host_proves(&host.code).await;
    client.is_called("client").await;
    client.let_go().await;

    for (client, level, told) in [
        (&wrong, " WARN ", "a client tried a wrong pairing code"),
        (&early, "DEBUG ", "it does not follow the pairing"),
        (&client, " INFO ", "a client was paired"),
    ] {
        let fingerprint = client.identity.certificate().fingerprint().to_string();
        until(|| !logged(&fingerprint).is_empty()).await;
        let lines = logged(&fingerprint);
        assert!(
            matches!(lines.as_slice(), [line] if line.contains(level) && line.contains(told)),
            "{lines:?}"
        );
    }
    for code in [&guess, &host.code] {
        for text in [code.to_string(), code.to_string().replace('-', "")] {
            assert!(logged(&text).is_empty());
        }
    }
    for (code, side, binding) in [
        (&guess, Side::Client, &wrong.binding),
        (&host.code, Side::Client, &client.binding),
        (&host.code, Side::Host, &client.binding),
    ] {
        // As it goes over the wire, and as `Debug` shows the bytes.
        let sent = serde_json::to_string(&proof(code, side, binding)).unwrap();
        for text in [sent.replace(',', ", "), sent] {
            assert!(logged(text.trim_matches(['[', ']'])).is_empty());
        }
    }
}

#[test]
fn what_cannot_be_kept_has_its_cause() {
    let error = full_disk();

    assert_eq!(
        reason(&error),
        "the pairings cannot be read or kept: no space left"
    );
}
