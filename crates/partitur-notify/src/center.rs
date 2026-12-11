//! A notifier over a notification centre that names each notification by an identifier, as
//! macOS's `UNUserNotificationCenter` does.
//!
//! [`CenterNotifier`] queues each command for one worker thread and returns at once. The worker
//! reaches the centre once, before its first command, and keeps it; a centre that cannot be
//! reached is reported by every notice, and nothing is shown. A notice is posted under its
//! key's [tag](NoticeKey::tag) as the identifier, so the centre replaces the notice shown for
//! that key, and withdrawing a shown key removes the notification with that identifier.
//!
//! What the centre tells later arrives through [`Reports`], from whatever thread the centre
//! calls on: a click names the identifier of the notification clicked and counts while its key
//! is shown; a notification the centre could not deliver is forgotten and reported as
//! [`NotifierEvent::Failed`].
//!
//! The centre itself is behind [`Center`], so everything here runs against a fake on any host.
//! Dropping the notifier closes the queue and does not wait: the worker finishes the command it
//! runs and ends.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use partitur_core::{Notice, NoticeKey, Notifier, NotifierEvent};

use crate::shown::Shown;

/// A notification centre, as the worker uses it.
pub(crate) trait Center {
    /// Posts a notification under `identifier`, in place of any the centre shows under it.
    ///
    /// # Errors
    ///
    /// Returns why the notification could not be handed to the centre. A failure the centre
    /// finds later goes to [`Reports::failed`].
    fn post(&mut self, identifier: &str, title: &str, body: &str) -> Result<(), String>;

    /// Takes away the notification shown under `identifier`, delivered or still on its way.
    fn remove(&mut self, identifier: &str);
}

/// Where a centre reports what happens to the notifications after they were posted.
#[derive(Debug, Clone)]
pub(crate) struct Reports {
    shown: Arc<Shown>,
    events: UnboundedSender<NotifierEvent>,
}

impl Reports {
    /// The notification under `identifier` was clicked: reported while its key is shown.
    pub(crate) fn clicked(&self, identifier: &str) {
        let event = NoticeKey::from_tag(identifier).and_then(|key| self.shown.click(&key));
        if let Some(event) = event {
            let _ = self.events.unbounded_send(event);
        }
    }

    /// The centre could not deliver the notification under `identifier`, for `reason`: its key
    /// is shown no longer, and the failure is reported.
    pub(crate) fn failed(&self, identifier: &str, reason: &str) {
        if let Some(key) = NoticeKey::from_tag(identifier) {
            self.shown.withdraw(&key);
        }
        self.report(reason);
    }

    /// The centre refuses notifications altogether, for `reason`: the failure is reported.
    /// The keys stay shown, since the user may allow notifications at any time.
    pub(crate) fn refused(&self, reason: &str) {
        self.report(reason);
    }

    /// Sends a failure to the receiver, if it is still there.
    fn report(&self, reason: &str) {
        let _ = self
            .events
            .unbounded_send(NotifierEvent::Failed(reason.to_owned()));
    }
}

/// A command for the worker.
#[derive(Debug)]
enum Command {
    Show(Notice),
    Withdraw(NoticeKey),
}

/// The [`Notifier`] over a [`Center`].
#[derive(Debug)]
pub(crate) struct CenterNotifier {
    commands: Sender<Command>,
}

impl CenterNotifier {
    /// Starts the worker thread `name` and returns the notifier with the receiver of what it
    /// reports. The worker calls `connect` once, with where the centre reports to, and shows
    /// nothing when it fails.
    pub(crate) fn start<C: Center>(
        name: &str,
        connect: impl FnOnce(Reports) -> Result<C, String> + Send + 'static,
    ) -> (Self, UnboundedReceiver<NotifierEvent>) {
        let (events, receiver) = unbounded();
        let (commands, queue) = mpsc::channel();
        let reports = Reports {
            shown: Arc::new(Shown::default()),
            events,
        };
        let failed = reports.clone();
        let spawned = thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || Worker::new(connect(reports.clone()), reports).run(&queue));
        if let Err(error) = spawned {
            failed.report(&format!("could not start the notification thread: {error}"));
        }
        (Self { commands }, receiver)
    }
}

impl Notifier for CenterNotifier {
    fn show(&mut self, notice: Notice) {
        // A worker that is gone has nothing left to show anything with.
        let _ = self.commands.send(Command::Show(notice));
    }

    fn withdraw(&mut self, key: &NoticeKey) {
        let _ = self.commands.send(Command::Withdraw(key.clone()));
    }
}

/// What the worker thread owns: the centre, or why it could not be reached.
struct Worker<C> {
    center: Result<C, String>,
    reports: Reports,
}

impl<C: Center> Worker<C> {
    fn new(center: Result<C, String>, reports: Reports) -> Self {
        Self { center, reports }
    }

    /// Carries out every command until the notifier is dropped.
    fn run(mut self, queue: &Receiver<Command>) {
        for command in queue {
            match command {
                Command::Show(notice) => self.show(&notice),
                Command::Withdraw(key) => self.withdraw(&key),
            }
        }
    }

    /// Posts `notice` under its key's tag, which replaces the notice shown for the key.
    fn show(&mut self, notice: &Notice) {
        let center = match &mut self.center {
            Ok(center) => center,
            Err(reason) => return self.reports.report(reason),
        };
        let identifier = notice.key.tag();
        self.reports.shown.show(notice.key.clone());
        if let Err(reason) = center.post(&identifier, &notice.summary, &notice.body) {
            self.reports.failed(&identifier, &reason);
        }
    }

    /// Removes the notification of `key` from the centre, when one is shown for it.
    fn withdraw(&mut self, key: &NoticeKey) {
        if !self.reports.shown.withdraw(key) {
            return;
        }
        if let Ok(center) = &mut self.center {
            center.remove(&key.tag());
        }
    }
}

#[cfg(test)]
mod tests;
