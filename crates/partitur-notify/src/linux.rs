//! Notifications over D-Bus, through the desktop's `org.freedesktop.Notifications` service.
//!
//! [`DbusNotifier`] queues each command and returns at once. A worker thread, `notify-dbus`,
//! runs the commands in order on a D-Bus connection it opens at its first command, each call
//! driven to its end on the thread with `zbus::block_on`:
//! showing a notice calls `Notify` as the application `Partitur` with the icon and desktop entry
//! `mhert.partitur` and one default action, replacing the notification shown for the notice's
//! key, and withdrawing calls `CloseNotification` for the key's notification, if it has one.
//!
//! The body is sent as plain text. When a connection opens the worker asks the service once
//! for its capabilities (`GetCapabilities`); while the service lists `body-markup`, which makes
//! it read the body as markup, the body's `&`, `<` and `>` are escaped, so text an agent chose
//! cannot be taken for markup. A failed query does not fail the notice: the body is escaped
//! then, which is the safe side.
//!
//! With each connection the worker starts a second thread, `notify-dbus-signals`, which reads
//! the signals the service sends (the match rule names it as their sender): `ActionInvoked` with the default action on a known notification is
//! reported as [`NotifierEvent::Clicked`], and `NotificationClosed` forgets that notification.
//! Both threads share the [`Registry`] of shown notifications.
//!
//! A service that hands out activation tokens sends `ActivationToken` just before the
//! `ActionInvoked` of the same notification. The signal thread keeps that token for a known
//! notification, one per notification, and the click on it carries the token; a click without
//! one carries none. The token is dropped with that notification's next `ActionInvoked`,
//! whatever its action, and when the notification closes, so it is used at most once.
//!
//! A connection that cannot be opened, or a call that fails, is reported as
//! [`NotifierEvent::Failed`]. After a failed call the worker closes that connection and opens
//! a new one straight away, so a click on a notification that still shows is heard without
//! waiting for the next command; when that fails too, the next command opens one. A call that
//! gets no answer within ten seconds fails.
//!
//! Dropping the notifier closes the command queue and does not wait. The worker finishes the
//! command it runs, closes its connection, which ends the signal stream and with it the signal
//! thread, joins the signal thread and ends.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use futures::StreamExt;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use partitur_core::{Notice, NoticeKey, Notifier, NotifierEvent};
use zbus::connection::Builder;
use zbus::message::Type;
use zbus::{Connection, MatchRule, Message, MessageStream, Variant, block_on};

use crate::registry::{self, Registry};

/// The longest a call to the notification service may take before it counts as failed.
const CALL_LIMIT: Duration = Duration::from_secs(10);

const SERVICE: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const APP_NAME: &str = "Partitur";
const APP_ID: &str = "mhert.partitur";
const DEFAULT_ACTION: &str = "default";

/// What went wrong talking to the notification service.
#[derive(Debug, thiserror::Error)]
enum DbusError {
    #[error("could not reach the notification service: {0}")]
    Connect(zbus::Error),
    #[error("could not show a notification: {0}")]
    Show(zbus::Error),
    #[error("could not withdraw a notification: {0}")]
    Withdraw(zbus::Error),
    #[error("could not start a notification thread: {0}")]
    Spawn(std::io::Error),
}

/// A command for the worker.
enum Command {
    Show(Notice),
    Withdraw(NoticeKey),
}

/// The [`Notifier`] over D-Bus.
#[derive(Debug)]
pub struct DbusNotifier {
    commands: Sender<Command>,
}

impl DbusNotifier {
    /// Starts the worker for the bus at `address`, or for the session bus when it is `None`,
    /// and returns the notifier with the receiver of what it reports. Nothing connects before
    /// the first command.
    pub fn start_on(address: Option<String>) -> (Self, UnboundedReceiver<NotifierEvent>) {
        let (events, receiver) = unbounded();
        let (commands, queue) = mpsc::channel();
        let worker = Worker {
            address,
            registry: Arc::new(Mutex::new(Registry::default())),
            events: events.clone(),
            link: None,
        };
        thread::Builder::new()
            .name("notify-dbus".to_owned())
            .spawn(move || worker.run(&queue))
            .map_or_else(|error| report(&events, &DbusError::Spawn(error)), drop);
        (Self { commands }, receiver)
    }
}

impl Notifier for DbusNotifier {
    fn show(&mut self, notice: Notice) {
        // A worker that is gone has nothing left to show anything with.
        let _ = self.commands.send(Command::Show(notice));
    }

    fn withdraw(&mut self, key: &NoticeKey) {
        let _ = self.commands.send(Command::Withdraw(key.clone()));
    }
}

/// Sends a failure to the receiver, if it is still there.
fn report(events: &UnboundedSender<NotifierEvent>, error: &DbusError) {
    let _ = events.unbounded_send(NotifierEvent::Failed(error.to_string()));
}

/// The worker thread's state.
struct Worker {
    address: Option<String>,
    registry: Arc<Mutex<Registry>>,
    events: UnboundedSender<NotifierEvent>,
    link: Option<Link>,
}

impl Worker {
    /// Runs commands until the notifier is dropped, then closes the connection.
    fn run(mut self, queue: &Receiver<Command>) {
        for command in queue {
            if let Err(error) = self.handle(command) {
                report(&self.events, &error);
            }
        }
        if let Some(link) = self.link.take() {
            link.close();
        }
    }

    /// Runs one command on the open connection, opening one if there is none. When the
    /// command failed, the connection is closed and a new one opened in its place.
    fn handle(&mut self, command: Command) -> Result<(), DbusError> {
        let step = match command {
            Command::Withdraw(key) => match registry::lock(&self.registry).remove(&key) {
                Some(id) => Step::Close(id),
                None => return Ok(()),
            },
            Command::Show(notice) => Step::Notify(notice),
        };
        let link = match self.link.take() {
            Some(link) => link,
            None => Link::open(self.address.as_deref(), &self.registry, &self.events)?,
        };
        let outcome = match step {
            Step::Notify(notice) => notify(&link.connection, link.markup, &self.registry, notice),
            Step::Close(id) => close(&link.connection, id),
        };
        self.link = if outcome.is_ok() {
            Some(link)
        } else {
            link.close();
            // The command's failure is the one reported; a connection that does not open now
            // is reported by the command that needs it.
            Link::open(self.address.as_deref(), &self.registry, &self.events).ok()
        };
        outcome
    }
}

/// A call the worker makes.
enum Step {
    Notify(Notice),
    Close(u32),
}

/// Shows `notice` in place of the notification shown for its key and records the new one; its
/// body is escaped when the service reads `markup`.
fn notify(
    connection: &Connection,
    markup: bool,
    registry: &Mutex<Registry>,
    notice: Notice,
) -> Result<(), DbusError> {
    let replaces = registry::lock(registry).id(&notice.key).unwrap_or(0);
    let text = if markup {
        escaped(&notice.body)
    } else {
        notice.body.clone()
    };
    let actions: &[&str] = &[DEFAULT_ACTION, "Open"];
    let hints = HashMap::from([("desktop-entry", Variant::from(APP_ID))]);
    let body = (
        APP_NAME,
        replaces,
        APP_ID,
        notice.summary.as_str(),
        text.as_str(),
        actions,
        hints,
        -1_i32,
    );
    let id: u32 =
        block_on(connection.call_method(Some(SERVICE), PATH, Some(SERVICE), "Notify", &body))
            .and_then(|reply| reply.body().deserialize())
            .map_err(DbusError::Show)?;
    registry::lock(registry).shown(notice.key, id);
    Ok(())
}

/// Whether the service reads the body as markup: it lists `body-markup` among its
/// capabilities, or the query failed.
fn reads_markup(connection: &Connection) -> bool {
    block_on(connection.call_method(Some(SERVICE), PATH, Some(SERVICE), "GetCapabilities", &()))
        .and_then(|reply| reply.body().deserialize::<Vec<String>>())
        .map_or(true, |capabilities| {
            capabilities
                .iter()
                .any(|capability| capability == "body-markup")
        })
}

/// `text` with `&`, `<` and `>` escaped for a service that reads markup.
fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
    out
}

/// Takes away the notification numbered `id`.
fn close(connection: &Connection, id: u32) -> Result<(), DbusError> {
    block_on(connection.call_method(Some(SERVICE), PATH, Some(SERVICE), "CloseNotification", &id))
        .map(drop)
        .map_err(DbusError::Withdraw)
}

/// An open connection, whether its service reads markup, and the thread that reads its
/// signals.
struct Link {
    connection: Connection,
    markup: bool,
    signals: JoinHandle<()>,
}

impl Link {
    /// Connects to the bus at `address`, or to the session bus, asks whether the service reads
    /// markup, subscribes to the service's signals and starts the thread that reads them.
    fn open(
        address: Option<&str>,
        registry: &Arc<Mutex<Registry>>,
        events: &UnboundedSender<NotifierEvent>,
    ) -> Result<Self, DbusError> {
        let builder = match address {
            Some(address) => Builder::address(address),
            None => Builder::session(),
        };
        let connection =
            block_on(builder.method_timeout(CALL_LIMIT).build()).map_err(DbusError::Connect)?;
        let markup = reads_markup(&connection);
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(SERVICE)
            .interface(SERVICE)
            .path(PATH)
            .build()
            .map_err(DbusError::Connect)?;
        let messages = block_on(MessageStream::for_match_rule(rule, &connection, None))
            .map_err(DbusError::Connect)?;
        let registry = Arc::clone(registry);
        let events = events.clone();
        let signals = thread::Builder::new()
            .name("notify-dbus-signals".to_owned())
            .spawn(move || block_on(read_signals(messages, &registry, &events)))
            .map_err(DbusError::Spawn)?;
        Ok(Self {
            connection,
            markup,
            signals,
        })
    }

    /// Closes the connection, which ends its signal stream, and waits for the signal thread.
    fn close(self) {
        // A connection that broke already needs no closing.
        let _ = block_on(self.connection.close());
        let _ = self.signals.join();
    }
}

/// Reads the service's signals until the connection closes.
async fn read_signals(
    messages: MessageStream,
    registry: &Mutex<Registry>,
    events: &UnboundedSender<NotifierEvent>,
) {
    let mut tokens = HashMap::new();
    let mut messages = std::pin::pin!(messages.filter_map(|message| async move { message.ok() }));
    while let Some(message) = messages.next().await {
        if let Some(event) = signal(&message, registry, &mut tokens) {
            let _ = events.unbounded_send(event);
        }
    }
}

/// Takes up one signal and returns what it reports; `tokens` holds the activation tokens of
/// the known notifications that have not been clicked yet.
fn signal(
    message: &Message,
    registry: &Mutex<Registry>,
    tokens: &mut HashMap<u32, String>,
) -> Option<NotifierEvent> {
    let header = message.header();
    match header.member()?.as_str() {
        "ActivationToken" => {
            let (id, token) = message.body().deserialize::<(u32, String)>().ok()?;
            if registry::lock(registry).key(id).is_some() {
                tokens.insert(id, token);
            }
            None
        }
        "ActionInvoked" => {
            let (id, action) = message.body().deserialize::<(u32, String)>().ok()?;
            let token = tokens.remove(&id);
            (action == DEFAULT_ACTION)
                .then(|| registry::lock(registry).key(id))
                .flatten()
                .map(|key| NotifierEvent::Clicked { key, token })
        }
        "NotificationClosed" => {
            let (id, _reason) = message.body().deserialize::<(u32, u32)>().ok()?;
            tokens.remove(&id);
            registry::lock(registry).closed(id);
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::escaped;

    #[test]
    fn escaped_replaces_the_markup_characters() {
        assert_eq!(escaped("a & b"), "a &amp; b");
        assert_eq!(escaped("<i>"), "&lt;i&gt;");
        assert_eq!(escaped("x > y"), "x &gt; y");
    }

    #[test]
    fn escaped_keeps_everything_else() {
        assert_eq!(
            escaped("Read main.rs — \"ok\" 'é'"),
            "Read main.rs — \"ok\" 'é'"
        );
        assert_eq!(escaped(""), "");
    }
}
