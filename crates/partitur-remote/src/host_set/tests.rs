#![allow(clippy::unwrap_used, clippy::panic)]

use std::net::UdpSocket;

use partitur_core::testing::{at_host, host};
use partitur_core::{FilesRequestId, NetAddress};
use tokio::sync::oneshot;

use super::*;
use crate::test_support::{
    Held, Keys, MemoryKnown, TestHost, Told, VERSION, drained, next, offer_a_code, sinks, typed,
    until, within,
};

/// The port, what it changes, and what the app hears of it.
struct Window {
    links: Held<Links>,
    hosts: Hosts,
    known: Arc<MemoryKnown>,
    notes: ToolNotes,
    told: Told,
}

impl Window {
    /// The window of the laptop that `keys` are of. It knows no host.
    fn new(keys: &Keys) -> Self {
        let known = Arc::new(MemoryKnown::new(Arc::clone(&keys.laptop)));
        let notes = ToolNotes::default();
        let (sinks, told) = sinks();
        let linking = Linking {
            known: Arc::<MemoryKnown>::clone(&known),
            version: VERSION.parse().unwrap(),
            notes: notes.clone(),
            html: HtmlOffer::default(),
        };
        let hosts = Hosts::default();
        let links = Links::start(hosts.clone(), linking, sinks).unwrap();
        Self {
            links: Held::new(links),
            hosts,
            known,
            notes,
            told,
        }
    }

    /// A window that knows `pc`, the host that `keys` are for.
    fn knowing(keys: &Keys) -> Self {
        let window = Self::new(keys);
        window.known.remember(&host("pc"), &keys.host).unwrap();
        window
    }

    fn connect(&self, link: u64, address: NetAddress) {
        self.links.connect(HostLinkId(link), pc(address));
    }

    fn pair(&self, address: NetAddress, code: &str) {
        self.links.pair(pc(address), TypedCode::new(code));
    }

    /// The connection that is there now, as the next thing the app hears.
    async fn connected(&mut self) -> HostLinkId {
        match next(&mut self.told.hosts).await {
            HostEvent::Connected { host, link, .. } if host == self::host("pc") => link,
            other => panic!("not connected: {other:?}"),
        }
    }

    /// The connection that is lost and why, as the next thing the app hears.
    async fn lost(&mut self) -> (HostLinkId, String) {
        match next(&mut self.told.hosts).await {
            HostEvent::Lost { link, reason, .. } => (link, reason),
            other => panic!("not lost: {other:?}"),
        }
    }

    /// Why `pc` was not paired, as the next thing the app hears.
    async fn not_paired(&mut self) -> String {
        match next(&mut self.told.hosts).await {
            HostEvent::PairingFailed { host, reason } if host == self::host("pc") => reason,
            other => panic!("paired: {other:?}"),
        }
    }

    fn certificate(&self) -> Option<Certificate> {
        self.known.certificate(&host("pc")).unwrap()
    }
}

fn pc(address: NetAddress) -> HostTarget {
    HostTarget {
        host: host("pc"),
        address,
    }
}

fn address_of(host: &TestHost) -> NetAddress {
    typed(host.server.address())
}

/// A socket nobody answers at, and its address.
fn silent() -> (UdpSocket, NetAddress) {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.set_nonblocking(true).unwrap();
    let address = typed(socket.local_addr().unwrap());
    (socket, address)
}

const NOT_PAIRED: &str = "pc is not paired with this computer; run \"partitur pair\" there and \
                          enter the code in the settings";

#[tokio::test]
async fn a_host_is_connected_when_asked() {
    let mut pc = TestHost::start();
    let mut window = Window::knowing(&pc.keys);

    window.connect(3, address_of(&pc));

    assert_eq!(window.connected().await, HostLinkId(3));
    pc.side().await;
    let name = window.hosts.with(&host("pc"), |pc| pc.host().clone());
    assert_eq!(name, Ok(host("pc")));
    let other = window.hosts.with(&host("server"), |_| ());
    assert_eq!(other, Err(NotConnected(host("server"))));
}

#[tokio::test]
async fn a_host_that_is_not_paired_says_so() {
    let pc = TestHost::start();
    let mut window = Window::new(&pc.keys);
    let (socket, address) = silent();

    window.connect(3, address);

    let lost = window.lost().await;
    assert_eq!(lost, (HostLinkId(3), NOT_PAIRED.to_owned()));
    assert!(window.hosts.with(&host("pc"), |_| ()).is_err());
    // Nobody there has heard of it.
    let heard = socket.recv(&mut [0; 1]).unwrap_err();
    assert_eq!(heard.kind(), std::io::ErrorKind::WouldBlock);
}

#[tokio::test]
async fn what_is_known_of_the_hosts_and_cannot_be_read_is_the_reason() {
    let pc = TestHost::start();
    let mut window = Window::knowing(&pc.keys);
    window.known.fail(true);

    window.connect(3, address_of(&pc));
    let (_, reason) = window.lost().await;
    assert_eq!(reason, "the pairings cannot be read or kept: disk failure");

    window.pair(address_of(&pc), "code");
    window.known.fail(false);
    // One that cannot be a code is not tried at all.
    let reason = window.not_paired().await;
    assert_eq!(reason, crate::MalformedCode.to_string());
}

#[tokio::test]
async fn pairing_remembers_and_a_connect_after_it_works() {
    let pc = TestHost::start();
    pc.keys.unpair();
    let mut window = Window::new(&pc.keys);
    let code = offer_a_code(&pc.keys.access);

    window.pair(address_of(&pc), &code.to_string());

    let heard = next(&mut window.told.hosts).await;
    assert_eq!(heard, HostEvent::Paired { host: host("pc") });
    assert!(window.certificate().unwrap() == pc.keys.host);
    let kept = pc.keys.records.kept();
    let laptop = pc.keys.laptop.certificate();
    assert!(
        kept.iter()
            .any(|kept| kept.is_laptop("test laptop", laptop)),
        "{kept:?}"
    );
    window.connect(1, address_of(&pc));
    assert_eq!(window.connected().await, HostLinkId(1));
}

#[tokio::test]
async fn a_failed_pairing_keeps_the_certificate_before() {
    let pc = TestHost::start();
    let mut window = Window::knowing(&pc.keys);
    offer_a_code(&pc.keys.access);
    let other = PairingCode::generate().unwrap();

    window.pair(address_of(&pc), &other.to_string());

    let reason = window.not_paired().await;
    assert_eq!(reason, PairError::WrongCode.to_string());
    assert!(window.certificate().unwrap() == pc.keys.host);
    window.connect(1, address_of(&pc));
    window.connected().await;
}

#[tokio::test]
async fn a_certificate_that_cannot_be_kept_fails_the_pairing() {
    let pc = TestHost::start();
    let mut window = Window::new(&pc.keys);
    let code = offer_a_code(&pc.keys.access);
    // The host asks for its own records only after the identity was read here.
    let known = Arc::clone(&window.known);
    pc.keys.records.ask(move |_| {
        known.fail(true);
        Ok(())
    });

    window.pair(address_of(&pc), &code.to_string());

    let reason = window.not_paired().await;
    assert_eq!(reason, "the pairings cannot be read or kept: disk failure");
    window.known.fail(false);
    assert!(window.certificate().is_none());
}

#[tokio::test]
async fn pairing_one_host_does_not_hold_up_another() {
    let pc = TestHost::start();
    let mut window = Window::knowing(&pc.keys);
    let (_socket, address) = silent();
    let code = PairingCode::generate().unwrap();
    let server = HostTarget {
        host: host("server"),
        address,
    };

    window.links.pair(server, TypedCode::new(code.to_string()));
    window.connect(1, address_of(&pc));

    assert_eq!(window.connected().await, HostLinkId(1));
}

#[tokio::test]
async fn a_forgotten_host_is_not_connected_and_not_known() {
    let mut pc = TestHost::start();
    let mut window = Window::knowing(&pc.keys);
    window.connect(1, address_of(&pc));
    window.connected().await;

    window.links.forget(&host("pc"));

    assert_eq!(window.lost().await.0, HostLinkId(1));
    within(pc.side().await.dropped).await.unwrap();
    window.connect(2, address_of(&pc));
    let lost = window.lost().await;
    assert_eq!(lost, (HostLinkId(2), NOT_PAIRED.to_owned()));
    assert!(window.certificate().is_none());
}

#[tokio::test]
async fn a_host_that_cannot_be_forgotten_is_disconnected_all_the_same() {
    let pc = TestHost::start();
    let mut window = Window::knowing(&pc.keys);
    window.connect(1, address_of(&pc));
    window.connected().await;
    window.known.fail(true);

    window.links.forget(&host("pc"));

    assert_eq!(window.lost().await.0, HostLinkId(1));
    // The commands are carried out in turn, so the forgetting is over once this one is answered.
    window.connect(2, address_of(&pc));
    assert_eq!(window.lost().await.0, HostLinkId(2));
    window.known.fail(false);
    assert!(window.certificate().is_some());
}

#[tokio::test]
async fn a_disconnected_host_stays_known() {
    let mut pc = TestHost::start();
    let mut window = Window::knowing(&pc.keys);
    window.connect(1, address_of(&pc));
    window.connected().await;

    window.links.disconnect(&host("pc"));

    assert_eq!(window.lost().await.0, HostLinkId(1));
    within(pc.side().await.dropped).await.unwrap();
    assert!(window.certificate().is_some());
    window.connect(2, address_of(&pc));
    assert_eq!(window.connected().await, HostLinkId(2));
}

#[tokio::test]
async fn connecting_again_leaves_one_connection_and_one_listener() {
    let mut pc = TestHost::start();
    let mut window = Window::knowing(&pc.keys);
    window.connect(1, address_of(&pc));
    window.connected().await;
    let first = pc.side().await;

    window.connect(2, address_of(&pc));

    assert_eq!(window.lost().await.0, HostLinkId(1));
    assert_eq!(window.connected().await, HostLinkId(2));
    within(first.dropped).await.unwrap();
    let _second = pc.side().await;
    let notes = format!("{:?}", window.notes);
    assert!(notes.contains("Listeners(1)"), "{notes}");
}

/// The end of the connection is held up by somebody who reads a picture of the host.
#[tokio::test]
async fn a_command_does_not_wait_for_a_host_that_is_dropped() {
    let mut pc = TestHost::start();
    let mut window = Window::knowing(&pc.keys);
    window.connect(1, address_of(&pc));
    window.connected().await;
    let _side = pc.side().await;
    let (release, released) = mpsc::channel::<()>();
    let reads = window.hosts.with(&host("pc"), |pc| {
        pc.read_image(FilesRequestId(1), at_host("pc", "/w/a.png"), move |_| {
            let _ = released.recv();
        });
    });
    reads.unwrap();

    window.links.disconnect(&host("pc"));

    // On a thread of its own, so that a command that waits fails the test and does not hang it.
    let (tell, refused) = oneshot::channel();
    let hosts = window.hosts.clone();
    thread::spawn(move || {
        while hosts.with(&host("pc"), |_| ()).is_ok() {
            thread::sleep(std::time::Duration::from_millis(2));
        }
        let _ = tell.send(());
    });
    within(refused).await.unwrap();
    // The connection has not ended yet.
    assert_eq!(drained(&mut window.told.hosts), []);
    drop(release);
    assert_eq!(window.lost().await.0, HostLinkId(1));
}

#[tokio::test]
async fn dropping_the_port_closes_every_connection() {
    let mut pc = TestHost::start();
    let mut window = Window::knowing(&pc.keys);
    window.connect(1, address_of(&pc));
    window.connected().await;
    let side = pc.side().await;

    window.links.dropped().await;

    // Told before the port was gone.
    let told = drained(&mut window.told.hosts);
    assert!(
        matches!(told.as_slice(), [HostEvent::Lost { .. }]),
        "{told:?}"
    );
    assert!(window.hosts.with(&host("pc"), |_| ()).is_err());
    within(side.dropped).await.unwrap();
}

/// A pairing that nobody answers takes longer than the test waits.
#[tokio::test]
async fn quitting_does_not_wait_for_a_pairing() {
    let pc = TestHost::start();
    let window = Window::new(&pc.keys);
    let (socket, address) = silent();
    let code = PairingCode::generate().unwrap();
    window.pair(address, &code.to_string());
    until(|| socket.recv(&mut [0; 2000]).is_ok()).await;

    window.links.dropped().await;
}
