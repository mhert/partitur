//! [`Awake`] against a fake logind on a private `dbus-daemon`, which never reaches the system's.
//!
//! The fake answers `Inhibit` with the write end of a fresh pipe and the test keeps the read end:
//! a read that ends tells that every write end is closed, and so that the lock was let go.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, PipeReader, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, LazyLock, Mutex};
use std::thread;
use std::time::Duration;

use tempfile::TempDir;
use tracing::Dispatch;
use tracing::subscriber::NoSubscriber;
use zbus::connection::Builder;
use zbus::{Connection, block_on};

use super::logind::INHIBIT;
use super::*;
use crate::test_support::processes;

/// How long a lock may take to be let go, and the longest a test waits for anything.
const LIMIT: Duration = Duration::from_secs(10);

/// How long a lock that is held has to stay so.
const STAYS: Duration = Duration::from_millis(100);

/// A bus that activates nothing and lets every client talk to every other.
const CONFIG: &str = r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#;

type Inhibit = (String, String, String, String);

/// The fake logind.
struct Logind {
    calls: Arc<Mutex<Vec<Inhibit>>>,
    /// The read end of each lock handed out, in order.
    locks: Arc<Mutex<Vec<PipeReader>>>,
    fail: Arc<Mutex<bool>>,
    delay: Arc<Mutex<Duration>>,
}

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Logind {
    fn inhibit(
        &self,
        what: String,
        who: String,
        why: String,
        mode: String,
    ) -> zbus::fdo::Result<zbus::OwnedFd> {
        thread::sleep(*self.delay.lock().unwrap());
        self.calls.lock().unwrap().push((what, who, why, mode));
        if *self.fail.lock().unwrap() {
            return Err(zbus::fdo::Error::AccessDenied("told to refuse".into()));
        }
        let (reader, writer) = std::io::pipe().unwrap();
        self.locks.lock().unwrap().push(reader);
        Ok(std::os::fd::OwnedFd::from(writer).into())
    }
}

/// A private bus with the fake logind on it. Dropping it kills the daemon.
struct Bus {
    address: String,
    calls: Arc<Mutex<Vec<Inhibit>>>,
    locks: Arc<Mutex<Vec<PipeReader>>>,
    fail: Arc<Mutex<bool>>,
    delay: Arc<Mutex<Duration>>,
    _service: Connection,
    daemon: Child,
    _folder: TempDir,
}

impl Bus {
    fn start() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let (daemon, address) = daemon(folder.path());
        let calls = Arc::default();
        let locks = Arc::default();
        let fail = Arc::default();
        let delay = Arc::default();
        let logind = Logind {
            calls: Arc::clone(&calls),
            locks: Arc::clone(&locks),
            fail: Arc::clone(&fail),
            delay: Arc::clone(&delay),
        };
        let service = block_on(
            Builder::address(address.as_str())
                .name("org.freedesktop.login1")
                .serve_at("/org/freedesktop/login1", logind)
                .build(),
        )
        .unwrap();
        Self {
            address,
            calls,
            locks,
            fail,
            delay,
            _service: service,
            daemon,
            _folder: folder,
        }
    }

    fn awake(&self) -> Awake {
        Awake::on(self.address.clone())
    }

    fn calls(&self) -> Vec<Inhibit> {
        self.calls.lock().unwrap().clone()
    }

    fn refuse(&self, refuse: bool) {
        *self.fail.lock().unwrap() = refuse;
    }

    /// Whether the `n`th lock handed out was let go within `within`.
    fn let_go(&self, n: usize, within: Duration) -> bool {
        let reader = self
            .locks
            .lock()
            .unwrap()
            .get(n)
            .unwrap()
            .try_clone()
            .unwrap();
        ended(reader, within)
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

/// Starts a `dbus-daemon` in `folder` and returns it with its address.
fn daemon(folder: &Path) -> (Child, String) {
    let config = folder.join("bus.conf");
    std::fs::write(&config, CONFIG).unwrap();
    let mut daemon = {
        let _processes = processes();
        Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address=1"])
            .arg(format!("--address=unix:tmpdir={}", folder.display()))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon, of the package dbus")
    };
    let mut address = String::new();
    BufReader::new(daemon.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    (daemon, address.trim().to_owned())
}

/// Whether every write end of `reader`'s pipe is closed within `within`. The reading thread
/// outlives a pipe that stays open until it is closed.
fn ended(mut reader: PipeReader, within: Duration) -> bool {
    let (done, read) = mpsc::channel();
    thread::spawn(move || {
        let mut byte = [0; 1];
        let _ = done.send(reader.read(&mut byte).ok());
    });
    matches!(read.recv_timeout(within), Ok(Some(0)))
}

/// What the log says when no lock can be had.
const WARNING: &str = "the computer may go to sleep while a client is connected";

/// A second subscriber beside the one of [`logged`], alive to the end. While `tracing` knows one
/// alone, a log line another thread reaches first is switched off for all when that thread has no
/// subscriber, and [`logged`] misses it.
static SECOND: LazyLock<Dispatch> = LazyLock::new(|| Dispatch::new(NoSubscriber::new()));

/// What `run` logs on this thread.
fn logged(run: impl FnOnce()) -> String {
    LazyLock::force(&SECOND);
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&buffer);
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || Sink(Arc::clone(&sink)))
        .finish();
    tracing::subscriber::with_default(subscriber, run);
    String::from_utf8(buffer.lock().unwrap().clone()).unwrap()
}

/// Where [`logged`] writes the log.
struct Sink(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn expected() -> Inhibit {
    let (what, who, why, mode) = INHIBIT;
    (what.into(), who.into(), why.into(), mode.into())
}

#[test]
fn the_first_holder_takes_the_lock() {
    let bus = Bus::start();
    let awake = bus.awake();

    let _held = awake.hold();

    assert_eq!(
        bus.calls(),
        [(
            "sleep".to_owned(),
            "Partitur".to_owned(),
            "a paired computer is connected".to_owned(),
            "block".to_owned()
        )]
    );
    assert!(!bus.let_go(0, STAYS));
}

#[test]
fn the_lock_lasts_until_the_last_holder_is_gone() {
    let bus = Bus::start();
    let awake = bus.awake();
    let first = awake.hold();
    let second = awake.clone().hold();
    assert_eq!(bus.calls(), [expected()]);

    drop(first);
    assert!(!bus.let_go(0, STAYS));

    drop(second);
    assert!(bus.let_go(0, LIMIT));
    assert_eq!(bus.calls().len(), 1);
}

#[test]
fn a_new_first_holder_takes_it_again() {
    let bus = Bus::start();
    let awake = bus.awake();
    drop(awake.hold());
    assert!(bus.let_go(0, LIMIT));

    let _held = awake.hold();

    assert_eq!(bus.calls(), [expected(), expected()]);
    assert!(!bus.let_go(1, STAYS));
}

#[test]
fn a_refused_lock_is_asked_for_again() {
    let bus = Bus::start();
    let awake = bus.awake();
    bus.refuse(true);
    drop(awake.hold());
    assert!(lock(&awake.shared).lock.is_none());

    bus.refuse(false);
    let _held = awake.hold();

    assert_eq!(bus.calls(), [expected(), expected()]);
    assert!(lock(&awake.shared).lock.is_some());
    assert!(!bus.let_go(0, STAYS));
}

#[test]
fn no_bus_holds_nothing_and_serves_on() {
    let folder = tempfile::tempdir().unwrap();
    let awake = Awake::on(format!(
        "unix:path={}",
        folder.path().join("none").display()
    ));

    let mut held = None;
    let log = logged(|| held = Some(awake.hold()));

    assert!(log.contains("could not reach the system bus: "), "{log}");
    assert!(lock(&awake.shared).lock.is_none());
    assert_eq!(lock(&awake.shared).holders, 1);

    drop(held);
    assert_eq!(lock(&awake.shared).holders, 0);
}

#[test]
fn a_failure_is_logged_once_until_it_changes() {
    let bus = Bus::start();
    let awake = bus.awake();
    bus.refuse(true);

    let log = logged(|| {
        drop(awake.hold());
        drop(awake.hold());
    });

    assert_eq!(log.matches(WARNING).count(), 1, "{log}");
    assert!(
        log.contains("systemd-logind did not block sleep: "),
        "{log}"
    );

    bus.refuse(false);
    let log = logged(|| {
        drop(awake.hold());
        bus.refuse(true);
        drop(awake.hold());
    });

    assert_eq!(log.matches(WARNING).count(), 1, "{log}");
    assert_eq!(bus.calls().len(), 4);
}

#[test]
fn a_second_holder_waits_for_the_first_call() {
    let bus = Bus::start();
    *bus.delay.lock().unwrap() = Duration::from_millis(200);
    let awake = bus.awake();

    let other = {
        let awake = awake.clone();
        thread::spawn(move || awake.hold())
    };
    let held = awake.hold();
    let other_held = other.join().unwrap();

    assert_eq!(bus.calls(), [expected()]);
    assert_eq!(lock(&awake.shared).holders, 2);
    drop((held, other_held));
    assert!(bus.let_go(0, LIMIT));
}
