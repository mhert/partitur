//! Drives [`DbusNotifier`] against a fake notification service on a private D-Bus daemon.
//!
//! Every test starts its own `dbus-daemon` on a socket in a fresh temporary folder, with a
//! configuration that names no service folders, so nothing is ever activated and neither the
//! user's session bus nor their notification daemon is reached. The daemon is killed when the
//! test ends, whether it passed or not. A fake `org.freedesktop.Notifications` records the calls
//! it gets, numbers the notifications 1, 2, … and fails on demand; the test emits the service's
//! signals itself.
#![cfg(target_os = "linux")]
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::channel::mpsc::{TryRecvError, UnboundedReceiver};
use partitur_core::{Notice, NoticeKey, Notifier, NotifierEvent, SessionId};
use partitur_notify::linux::DbusNotifier;
use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;
use zbus::message::Header;
use zbus::zvariant::OwnedValue;

const PATH: &str = "/org/freedesktop/Notifications";
const INTERFACE: &str = "org.freedesktop.Notifications";
const PATIENCE: Duration = Duration::from_secs(5);

/// A configuration for a bus that activates nothing and lets every client talk to every other.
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

/// One call the fake service received.
#[derive(Debug, Clone, PartialEq)]
enum Call {
    Notify {
        sender: String,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        desktop_entry: Option<String>,
        expire_timeout: i32,
    },
    Close {
        id: u32,
    },
}

/// The fake notification service.
struct Fake {
    calls: Arc<Mutex<Vec<Call>>>,
    fail: Arc<AtomicBool>,
    capabilities: Arc<Mutex<Option<Vec<String>>>>,
    asked: Arc<AtomicUsize>,
    next: u32,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Fake {
    #[allow(clippy::too_many_arguments, clippy::needless_pass_by_value)] // the D-Bus method's signature
    fn notify(
        &mut self,
        #[zbus(header)] header: Header<'_>,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> zbus::fdo::Result<u32> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(zbus::fdo::Error::Failed("told to fail".into()));
        }
        let desktop_entry = hints
            .get("desktop-entry")
            .and_then(|value| String::try_from(value.clone()).ok());
        self.calls.lock().expect("calls").push(Call::Notify {
            sender: header.sender().map(ToString::to_string).unwrap_or_default(),
            app_name,
            replaces_id,
            app_icon,
            summary,
            body,
            actions,
            desktop_entry,
            expire_timeout,
        });
        self.next += 1;
        Ok(self.next)
    }

    fn get_capabilities(&self) -> zbus::fdo::Result<Vec<String>> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.capabilities
            .lock()
            .expect("capabilities")
            .clone()
            .ok_or_else(|| zbus::fdo::Error::Failed("told to fail".into()))
    }

    fn close_notification(&mut self, id: u32) -> zbus::fdo::Result<()> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(zbus::fdo::Error::Failed("told to fail".into()));
        }
        self.calls.lock().expect("calls").push(Call::Close { id });
        Ok(())
    }
}

/// A running `dbus-daemon`, killed when dropped.
struct Daemon {
    child: Child,
}

impl Daemon {
    /// Starts a daemon listening on `address` and returns it with the address it prints.
    fn start(folder: &Path, address: &str) -> (Self, String) {
        let config = folder.join("bus.conf");
        std::fs::write(&config, CONFIG).expect("write the bus configuration");
        let mut child = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address=1"])
            .arg(format!("--address={address}"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start dbus-daemon");
        let stdout = child.stdout.take().expect("the daemon's output");
        let daemon = Self { child };
        let mut line = String::new();
        BufReader::new(stdout)
            .read_line(&mut line)
            .expect("read the bus address");
        (daemon, line.trim().to_owned())
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A private bus with the fake service on it.
struct Bus {
    address: String,
    calls: Arc<Mutex<Vec<Call>>>,
    fail: Arc<AtomicBool>,
    /// What the fake lists as its capabilities, `None` to fail the query.
    capabilities: Arc<Mutex<Option<Vec<String>>>>,
    /// How often the fake was asked for its capabilities.
    asked: Arc<AtomicUsize>,
    service: Connection,
    _daemon: Daemon,
    _folder: tempfile::TempDir,
}

impl Bus {
    fn start() -> Self {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let address = format!("unix:tmpdir={}", folder.path().display());
        Self::start_at(folder, &address)
    }

    fn start_at(folder: tempfile::TempDir, address: &str) -> Self {
        let (daemon, address) = Daemon::start(folder.path(), address);
        let calls = Arc::new(Mutex::new(Vec::new()));
        let fail = Arc::new(AtomicBool::new(false));
        let capabilities = Arc::new(Mutex::new(Some(vec!["body".into(), "actions".into()])));
        let asked = Arc::new(AtomicUsize::new(0));
        let fake = Fake {
            calls: Arc::clone(&calls),
            fail: Arc::clone(&fail),
            capabilities: Arc::clone(&capabilities),
            asked: Arc::clone(&asked),
            next: 0,
        };
        let service = Builder::address(address.as_str())
            .expect("the bus address")
            .name(INTERFACE)
            .expect("the service name")
            .serve_at(PATH, fake)
            .expect("serve the fake")
            .build()
            .expect("connect the fake service");
        Self {
            address,
            calls,
            fail,
            capabilities,
            asked,
            service,
            _daemon: daemon,
            _folder: folder,
        }
    }

    fn notifier(&self) -> (DbusNotifier, UnboundedReceiver<NotifierEvent>) {
        DbusNotifier::start_on(Some(self.address.clone()))
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.lock().expect("calls").clone()
    }

    fn notifies(&self) -> Vec<Call> {
        self.calls()
            .into_iter()
            .filter(|call| matches!(call, Call::Notify { .. }))
            .collect()
    }

    /// Waits until the service received `count` calls and returns them.
    fn wait_for_calls(&self, count: usize) -> Vec<Call> {
        assert!(
            wait_until(|| self.calls().len() >= count),
            "expected {count} calls, got {:?}",
            self.calls()
        );
        self.calls()
    }

    /// Shows and withdraws a notice of its own after `shown` notices and waits until its close
    /// arrives. The notifier runs its commands in order, so every notice shown before is then
    /// known to it.
    fn settle(&self, notifier: &mut DbusNotifier, shown: u32) {
        let key = key();
        notifier.show(notice(&key, "settle"));
        notifier.withdraw(&key);
        let close = Call::Close { id: shown + 1 };
        assert!(
            wait_until(|| self.calls().contains(&close)),
            "the settling notice was not closed: {:?}",
            self.calls()
        );
    }

    fn emit(&self, member: &str, body: &(impl serde::Serialize + zbus::zvariant::DynamicType)) {
        self.service
            .emit_signal(None::<&str>, PATH, INTERFACE, member, body)
            .expect("emit the signal");
    }
}

fn key() -> NoticeKey {
    NoticeKey::Session(SessionId::new())
}

fn notice(key: &NoticeKey, summary: &str) -> Notice {
    Notice {
        key: key.clone(),
        summary: summary.to_owned(),
        body: format!("{summary} body"),
    }
}

/// The body of the first notification the service received for a notice whose body is
/// `body`, with the service listing `capabilities`, or failing to when it is `None`.
fn body_sent(capabilities: Option<&[&str]>, body: &str) -> String {
    let bus = Bus::start();
    *bus.capabilities.lock().expect("capabilities") =
        capabilities.map(|listed| listed.iter().map(|name| (*name).to_owned()).collect());
    let (mut notifier, _events) = bus.notifier();
    notifier.show(Notice {
        key: key(),
        summary: "summary".into(),
        body: body.into(),
    });
    match &bus.wait_for_calls(1)[0] {
        Call::Notify { body, .. } => body.clone(),
        call @ Call::Close { .. } => panic!("not a Notify: {call:?}"),
    }
}

fn wait_until(mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + PATIENCE;
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    condition()
}

/// The next event within [`PATIENCE`].
fn next_event(events: &mut UnboundedReceiver<NotifierEvent>) -> NotifierEvent {
    let deadline = Instant::now() + PATIENCE;
    loop {
        match events.try_recv() {
            Ok(event) => return event,
            Err(TryRecvError::Closed) => panic!("the notifier's events ended"),
            Err(TryRecvError::Empty) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(TryRecvError::Empty) => panic!("no event within {PATIENCE:?}"),
        }
    }
}

/// A click on the notice of `key`, with the activation token `token`.
fn clicked(key: NoticeKey, token: Option<&str>) -> NotifierEvent {
    NotifierEvent::Clicked {
        key,
        token: token.map(ToOwned::to_owned),
    }
}

fn replaces(call: &Call) -> u32 {
    match call {
        Call::Notify { replaces_id, .. } => *replaces_id,
        Call::Close { .. } => panic!("not a Notify: {call:?}"),
    }
}

fn sender(call: &Call) -> String {
    match call {
        Call::Notify { sender, .. } => sender.clone(),
        Call::Close { .. } => panic!("not a Notify: {call:?}"),
    }
}

fn failure(event: NotifierEvent) -> String {
    match event {
        NotifierEvent::Failed(text) => text,
        NotifierEvent::Clicked { .. } => panic!("expected a failure, got {event:?}"),
    }
}

#[test]
fn show_sends_notify_with_the_app_identity() {
    let bus = Bus::start();
    let (mut notifier, _events) = bus.notifier();
    notifier.show(notice(&key(), "Waits for you"));
    let calls = bus.wait_for_calls(1);
    let Call::Notify { sender, .. } = &calls[0] else {
        panic!("not a Notify: {calls:?}");
    };
    assert_eq!(
        calls,
        vec![Call::Notify {
            sender: sender.clone(),
            app_name: "Partitur".into(),
            replaces_id: 0,
            app_icon: "mhert.partitur".into(),
            summary: "Waits for you".into(),
            body: "Waits for you body".into(),
            actions: vec!["default".into(), "Open".into()],
            desktop_entry: Some("mhert.partitur".into()),
            expire_timeout: -1,
        }]
    );
}

#[test]
fn a_server_that_reads_markup_gets_the_body_escaped() {
    assert_eq!(
        body_sent(Some(&["body", "body-markup"]), "<b>a</b> & b"),
        "&lt;b&gt;a&lt;/b&gt; &amp; b"
    );
}

#[test]
fn a_server_without_markup_gets_the_body_as_is() {
    assert_eq!(body_sent(Some(&["body"]), "<b>a</b> & b"), "<b>a</b> & b");
}

#[test]
fn a_failed_capabilities_query_escapes_the_body() {
    assert_eq!(
        body_sent(None, "<b>a</b> & b"),
        "&lt;b&gt;a&lt;/b&gt; &amp; b"
    );
}

#[test]
fn the_capabilities_are_asked_once_per_connection() {
    let bus = Bus::start();
    let (mut notifier, mut events) = bus.notifier();
    let key = key();
    notifier.show(notice(&key, "first"));
    notifier.show(notice(&key, "second"));
    bus.wait_for_calls(2);
    assert_eq!(bus.asked.load(Ordering::SeqCst), 1);
    bus.fail.store(true, Ordering::SeqCst);
    notifier.show(notice(&key, "refused"));
    failure(next_event(&mut events));
    bus.fail.store(false, Ordering::SeqCst);
    notifier.show(notice(&key, "again"));
    bus.wait_for_calls(3);
    assert_eq!(bus.asked.load(Ordering::SeqCst), 2);
}

#[test]
fn a_second_show_of_the_key_replaces() {
    let bus = Bus::start();
    let (mut notifier, _events) = bus.notifier();
    let key = key();
    notifier.show(notice(&key, "first"));
    notifier.show(notice(&key, "second"));
    let calls = bus.wait_for_calls(2);
    assert_eq!(replaces(&calls[0]), 0);
    assert_eq!(replaces(&calls[1]), 1);
}

#[test]
fn notices_of_other_keys_replace_nothing() {
    let bus = Bus::start();
    let (mut notifier, _events) = bus.notifier();
    notifier.show(notice(&key(), "first"));
    notifier.show(notice(&key(), "second"));
    let calls = bus.wait_for_calls(2);
    assert_eq!(replaces(&calls[1]), 0);
}

#[test]
fn withdraw_closes() {
    let bus = Bus::start();
    let (mut notifier, _events) = bus.notifier();
    let key = key();
    notifier.show(notice(&key, "first"));
    notifier.withdraw(&key);
    let calls = bus.wait_for_calls(2);
    assert_eq!(calls[1], Call::Close { id: 1 });
}

#[test]
fn a_show_after_withdraw_replaces_nothing() {
    let bus = Bus::start();
    let (mut notifier, _events) = bus.notifier();
    let key = key();
    notifier.show(notice(&key, "first"));
    notifier.withdraw(&key);
    notifier.show(notice(&key, "again"));
    let calls = bus.wait_for_calls(3);
    assert_eq!(replaces(&calls[2]), 0);
}

#[test]
fn withdrawing_an_unshown_key_closes_nothing() {
    let bus = Bus::start();
    let (mut notifier, _events) = bus.notifier();
    notifier.withdraw(&key());
    notifier.show(notice(&key(), "after"));
    let calls = bus.wait_for_calls(1);
    assert!(matches!(calls[..], [Call::Notify { .. }]), "{calls:?}");
}

#[test]
fn a_click_comes_back_as_clicked() {
    let bus = Bus::start();
    let (mut notifier, mut events) = bus.notifier();
    let key = key();
    notifier.show(notice(&key, "first"));
    bus.settle(&mut notifier, 1);
    bus.emit("ActionInvoked", &(1_u32, "default"));
    assert_eq!(next_event(&mut events), clicked(key, None));
}

#[test]
fn a_click_carries_the_activation_token_sent_before_it() {
    let bus = Bus::start();
    let (mut notifier, mut events) = bus.notifier();
    let key = key();
    notifier.show(notice(&key, "first"));
    bus.settle(&mut notifier, 1);
    bus.emit("ActivationToken", &(1_u32, "plasma-token-1"));
    bus.emit("ActionInvoked", &(1_u32, "default"));
    assert_eq!(
        next_event(&mut events),
        clicked(key, Some("plasma-token-1"))
    );
}

#[test]
fn a_token_belongs_to_its_own_notification_only() {
    let bus = Bus::start();
    let (mut notifier, mut events) = bus.notifier();
    let (first, second) = (key(), key());
    notifier.show(notice(&first, "first"));
    notifier.show(notice(&second, "second"));
    bus.settle(&mut notifier, 2);
    bus.emit("ActivationToken", &(1_u32, "for-the-first"));
    bus.emit("ActionInvoked", &(2_u32, "default"));
    assert_eq!(next_event(&mut events), clicked(second, None));
    bus.emit("ActionInvoked", &(1_u32, "default"));
    assert_eq!(
        next_event(&mut events),
        clicked(first, Some("for-the-first"))
    );
}

#[test]
fn a_token_is_used_for_one_click_only() {
    let bus = Bus::start();
    let (mut notifier, mut events) = bus.notifier();
    let key = key();
    notifier.show(notice(&key, "first"));
    bus.settle(&mut notifier, 1);
    bus.emit("ActivationToken", &(1_u32, "once"));
    bus.emit("ActionInvoked", &(1_u32, "default"));
    assert_eq!(next_event(&mut events), clicked(key.clone(), Some("once")));
    bus.emit("ActionInvoked", &(1_u32, "default"));
    assert_eq!(next_event(&mut events), clicked(key, None));
}

#[test]
fn another_action_uses_up_the_token() {
    let bus = Bus::start();
    let (mut notifier, mut events) = bus.notifier();
    let key = key();
    notifier.show(notice(&key, "first"));
    bus.settle(&mut notifier, 1);
    bus.emit("ActivationToken", &(1_u32, "for-other"));
    bus.emit("ActionInvoked", &(1_u32, "other"));
    bus.emit("ActionInvoked", &(1_u32, "default"));
    assert_eq!(next_event(&mut events), clicked(key, None));
}

#[test]
fn a_token_for_a_notification_not_shown_yet_is_not_kept() {
    let bus = Bus::start();
    let (mut notifier, mut events) = bus.notifier();
    let (first, later) = (key(), key());
    notifier.show(notice(&first, "first"));
    bus.settle(&mut notifier, 1);
    // The settling notice was 2, so the next notice will be 3.
    bus.emit("ActivationToken", &(3_u32, "too-early"));
    bus.emit("ActivationToken", &("not an id",));
    // The signals are read in order, so once this click is in, the token was seen.
    bus.emit("ActionInvoked", &(1_u32, "default"));
    assert_eq!(next_event(&mut events), clicked(first, None));
    notifier.show(notice(&later, "later"));
    bus.settle(&mut notifier, 3);
    bus.emit("ActionInvoked", &(3_u32, "default"));
    assert_eq!(next_event(&mut events), clicked(later, None));
}

#[test]
fn only_the_default_action_of_a_known_notice_is_a_click() {
    let bus = Bus::start();
    let (mut notifier, mut events) = bus.notifier();
    let (first, second) = (key(), key());
    notifier.show(notice(&first, "first"));
    notifier.show(notice(&second, "second"));
    bus.settle(&mut notifier, 2);
    bus.emit("ActivationToken", &(1_u32, "token"));
    bus.emit("ActionInvoked", &(1_u32, "other"));
    bus.emit("ActionInvoked", &(99_u32, "default"));
    bus.emit("ActionInvoked", &("not an id",));
    bus.emit("ActionInvoked", &(2_u32, "default"));
    assert_eq!(next_event(&mut events), clicked(second, None));
}

#[test]
fn signals_from_another_sender_are_ignored() {
    let bus = Bus::start();
    let (mut notifier, mut events) = bus.notifier();
    let (first, second) = (key(), key());
    notifier.show(notice(&first, "first"));
    notifier.show(notice(&second, "second"));
    bus.settle(&mut notifier, 2);
    let stranger = Builder::address(bus.address.as_str())
        .expect("the bus address")
        .build()
        .expect("connect a stranger");
    stranger
        .emit_signal(
            None::<&str>,
            PATH,
            INTERFACE,
            "ActionInvoked",
            &(1_u32, "default"),
        )
        .expect("emit the stranger's signal");
    bus.emit("ActionInvoked", &(2_u32, "default"));
    assert_eq!(next_event(&mut events), clicked(second, None));
}

#[test]
fn a_closed_notice_is_forgotten() {
    let bus = Bus::start();
    let (mut notifier, mut events) = bus.notifier();
    let (first, second) = (key(), key());
    notifier.show(notice(&first, "first"));
    notifier.show(notice(&second, "second"));
    bus.settle(&mut notifier, 2);
    bus.emit("NotificationClosed", &("not an id",));
    bus.emit("NotificationClosed", &(1_u32, 2_u32));
    bus.emit("ActionInvoked", &(1_u32, "default"));
    bus.emit("ActionInvoked", &(2_u32, "default"));
    assert_eq!(next_event(&mut events), clicked(second, None));
}

#[test]
fn without_a_server_show_reports_failed() {
    let folder = tempfile::tempdir().expect("a temporary folder");
    let address = format!("unix:path={}", folder.path().join("nobody").display());
    let (mut notifier, mut events) = DbusNotifier::start_on(Some(address));
    notifier.show(notice(&key(), "first"));
    let text = failure(next_event(&mut events));
    assert!(text.starts_with("could not reach"), "{text}");
}

#[test]
fn without_the_service_show_reports_failed() {
    let folder = tempfile::tempdir().expect("a temporary folder");
    let address = format!("unix:tmpdir={}", folder.path().display());
    let (_daemon, address) = Daemon::start(folder.path(), &address);
    let (mut notifier, mut events) = DbusNotifier::start_on(Some(address));
    notifier.show(notice(&key(), "first"));
    let text = failure(next_event(&mut events));
    assert!(text.starts_with("could not show"), "{text}");
}

#[test]
fn a_show_after_the_daemon_starts_reaches_it() {
    let folder = tempfile::tempdir().expect("a temporary folder");
    let address = format!("unix:path={}", folder.path().join("bus").display());
    let (mut notifier, mut events) = DbusNotifier::start_on(Some(address.clone()));
    notifier.show(notice(&key(), "too early"));
    failure(next_event(&mut events));
    let bus = Bus::start_at(folder, &address);
    notifier.show(notice(&key(), "in time"));
    let calls = bus.wait_for_calls(1);
    assert!(matches!(&calls[0], Call::Notify { summary, .. } if summary == "in time"));
}

#[test]
fn a_failed_call_reports_failed_and_the_next_show_connects_again() {
    let bus = Bus::start();
    let (mut notifier, mut events) = bus.notifier();
    let key = key();
    notifier.show(notice(&key, "first"));
    bus.wait_for_calls(1);
    bus.fail.store(true, Ordering::SeqCst);
    notifier.show(notice(&key, "refused"));
    let text = failure(next_event(&mut events));
    assert!(text.starts_with("could not show"), "{text}");
    bus.fail.store(false, Ordering::SeqCst);
    notifier.show(notice(&key, "again"));
    let calls = bus.wait_for_calls(2);
    assert_eq!(replaces(&calls[1]), 1);
    assert_ne!(sender(&calls[0]), sender(&calls[1]));
}

#[test]
fn a_click_after_a_failed_call_is_heard_without_another_command() {
    let bus = Bus::start();
    let (mut notifier, mut events) = bus.notifier();
    let shown = key();
    notifier.show(notice(&shown, "first"));
    bus.settle(&mut notifier, 1);
    bus.fail.store(true, Ordering::SeqCst);
    notifier.show(notice(&key(), "refused"));
    let text = failure(next_event(&mut events));
    assert!(text.starts_with("could not show"), "{text}");
    bus.emit("ActionInvoked", &(1_u32, "default"));
    assert_eq!(next_event(&mut events), clicked(shown, None));
}

#[test]
fn a_failed_withdraw_reports_failed() {
    let bus = Bus::start();
    let (mut notifier, mut events) = bus.notifier();
    let key = key();
    notifier.show(notice(&key, "first"));
    bus.wait_for_calls(1);
    bus.fail.store(true, Ordering::SeqCst);
    notifier.withdraw(&key);
    let text = failure(next_event(&mut events));
    assert!(text.starts_with("could not withdraw"), "{text}");
}

#[test]
fn dropping_the_notifier_leaves_the_bus() {
    let bus = Bus::start();
    let (mut notifier, _events) = bus.notifier();
    notifier.show(notice(&key(), "first"));
    let name = sender(&bus.wait_for_calls(1)[0]);
    let daemon = zbus::blocking::fdo::DBusProxy::new(&bus.service).expect("the bus's proxy");
    let owned = |name: &str| {
        daemon
            .name_has_owner(name.try_into().expect("a bus name"))
            .expect("ask the bus")
    };
    assert!(owned(&name));
    drop(notifier);
    assert!(wait_until(|| !owned(&name)), "{name} is still on the bus");
}

/// The environment variable that tells the child run of [`start_uses_the_session_bus_child`]
/// which private bus stands in for the session bus.
const CHILD_BUS: &str = "PARTITUR_NOTIFY_TEST_BUS";

#[test]
fn start_uses_the_session_bus() {
    let bus = Bus::start();
    let mut child = Command::new(std::env::current_exe().expect("the test binary"))
        .args([
            "--exact",
            "start_uses_the_session_bus_child",
            "--ignored",
            "--nocapture",
        ])
        .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
        .env(CHILD_BUS, &bus.address)
        .stdout(Stdio::null())
        .spawn()
        .expect("run the child test");
    let shown = wait_until(|| bus.notifies().len() == 1);
    // The child may not have stored the notification's id yet when its Notify arrives, and
    // drops a click on an id it does not know, so the click is repeated until the child ends.
    let deadline = Instant::now() + PATIENCE * 2;
    let mut status = None;
    while shown && status.is_none() && Instant::now() < deadline {
        bus.emit("ActionInvoked", &(1_u32, "default"));
        std::thread::sleep(Duration::from_millis(50));
        status = child.try_wait().expect("the child test's status");
    }
    let status = match status {
        Some(status) => status,
        None => child.wait().expect("the child test's status"),
    };
    assert!(shown, "the child's notice did not arrive");
    assert!(status.success(), "the child test failed");
}

/// Run by [`start_uses_the_session_bus`] with the session bus pointed at a private one; does
/// nothing when run on its own, so it never reaches the user's session bus.
#[test]
#[ignore = "run by start_uses_the_session_bus"]
fn start_uses_the_session_bus_child() {
    let Ok(private) = std::env::var(CHILD_BUS) else {
        return;
    };
    assert_eq!(
        std::env::var("DBUS_SESSION_BUS_ADDRESS").ok(),
        Some(private)
    );
    let (mut notifier, mut events) = partitur_notify::start();
    let key = key();
    notifier.show(notice(&key, "from start"));
    assert_eq!(next_event(&mut events), clicked(key, None));
}
