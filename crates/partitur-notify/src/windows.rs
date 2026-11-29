//! Toast notifications on Windows, under the application id `mhert.partitur`.
//!
//! [`ToastNotifier::start`] sets the process's explicit `AppUserModelID` to `mhert.partitur`, the
//! id the MSI's Start menu shortcut carries, so the window and its toasts belong together. Each
//! command is then queued for a worker thread, `notify-toast`, and the call returns at once.
//!
//! Before its first toast the worker makes sure the id is registered: when
//! `HKLM\Software\Classes\AppUserModelId\mhert.partitur`, which the MSI writes, is missing (the
//! zip build), it writes the same key under HKCU with the display name `Partitur`. Showing a
//! notice builds its toast from [`toast_xml`], tags it with the key's tag in the group
//! `partitur`, so it replaces the toast shown for that key, and shows it through a toast
//! notifier for `mhert.partitur`. The toast's `Activated` event reports
//! [`NotifierEvent::Clicked`] while its key is shown ([`Shown`]); a click in the Action Center
//! after Partitur quit does nothing, since nothing listens for it then. Withdrawing a shown key
//! removes its toast from the Action Center's history. Every step that fails, the toast's own
//! `Failed` event included, is reported as [`NotifierEvent::Failed`].
//!
//! Dropping the notifier closes the command queue and does not wait: the worker finishes the
//! command it runs and ends. The toasts it showed stay in the Action Center.
//!
//! None of this could be run from Linux, where it is only compiled for the Windows targets.
//! Whether the HKLM registration is honoured, whether the zip build's toasts show the name
//! `Partitur`, and that `Activated` fires for a toast clicked in the banner and in the Action
//! Center are checked by hand on Windows.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use partitur_core::{Notice, NoticeKey, Notifier, NotifierEvent};
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{
    ToastFailedEventArgs, ToastNotification, ToastNotificationManager,
    ToastNotifier as PlatformNotifier,
};
use windows::core::{HSTRING, IInspectable, Ref};

use crate::shown::Shown;
use crate::toast::{toast_xml, user_registration};

/// The application id toasts are shown under, the same as the MSI's shortcut carries.
const APP_ID: &str = "mhert.partitur";

/// The group every toast of Partitur belongs to, which withdrawing names with the tag.
const GROUP: &str = "partitur";

/// The registry key that registers [`APP_ID`], under HKLM from the MSI or under HKCU.
const REGISTRATION_KEY: &str = r"Software\Classes\AppUserModelId\mhert.partitur";

/// What went wrong showing toasts.
#[derive(Debug, thiserror::Error)]
enum ToastError {
    #[error("could not set Partitur's application id: {0}")]
    AppId(winsafe::co::HRESULT),
    #[error("could not register Partitur for notifications: {0}")]
    Register(windows::core::Error),
    #[error("could not show a notification: {0}")]
    Show(windows::core::Error),
    #[error("could not withdraw a notification: {0}")]
    Withdraw(windows::core::Error),
    #[error("a notification failed: {0}")]
    Failed(String),
    #[error("could not start the notification thread: {0}")]
    Spawn(std::io::Error),
}

/// A command for the worker.
enum Command {
    Show(Notice),
    Withdraw(NoticeKey),
}

/// The [`Notifier`] over Windows toasts.
#[derive(Debug)]
pub struct ToastNotifier {
    commands: Sender<Command>,
}

impl ToastNotifier {
    /// Sets the process's application id, starts the worker and returns the notifier with the
    /// receiver of what it reports.
    #[must_use]
    pub fn start() -> (Self, UnboundedReceiver<NotifierEvent>) {
        let (events, receiver) = unbounded();
        if let Err(error) = winsafe::SetCurrentProcessExplicitAppUserModelID(APP_ID) {
            report(&events, &ToastError::AppId(error));
        }
        let (commands, queue) = mpsc::channel();
        let worker = Worker {
            events: events.clone(),
            shown: Arc::new(Shown::default()),
            platform: None,
            toasts: HashMap::new(),
        };
        thread::Builder::new()
            .name("notify-toast".to_owned())
            .spawn(move || worker.run(&queue))
            .map_or_else(|error| report(&events, &ToastError::Spawn(error)), drop);
        (Self { commands }, receiver)
    }
}

impl Notifier for ToastNotifier {
    fn show(&mut self, notice: Notice) {
        // A worker that is gone has nothing left to show anything with.
        let _ = self.commands.send(Command::Show(notice));
    }

    fn withdraw(&mut self, key: &NoticeKey) {
        let _ = self.commands.send(Command::Withdraw(key.clone()));
    }
}

/// Sends a failure to the receiver, if it is still there.
fn report(events: &UnboundedSender<NotifierEvent>, error: &ToastError) {
    let _ = events.unbounded_send(NotifierEvent::Failed(error.to_string()));
}

/// The worker thread's state.
struct Worker {
    events: UnboundedSender<NotifierEvent>,
    shown: Arc<Shown>,
    /// The platform's toast notifier, made at the first toast.
    platform: Option<PlatformNotifier>,
    /// The toasts shown, kept so that their events keep coming.
    toasts: HashMap<NoticeKey, ToastNotification>,
}

impl Worker {
    /// Runs commands until the notifier is dropped.
    fn run(mut self, queue: &Receiver<Command>) {
        for command in queue {
            let outcome = match command {
                Command::Show(notice) => self.show(notice),
                Command::Withdraw(key) => self.withdraw(&key),
            };
            if let Err(error) = outcome {
                report(&self.events, &error);
            }
        }
    }

    /// Shows `notice` in place of the toast shown for its key, registering the application id
    /// and making the platform's notifier first if this is the first toast.
    fn show(&mut self, notice: Notice) -> Result<(), ToastError> {
        let platform = if let Some(platform) = self.platform.take() {
            platform
        } else {
            if let Err(error) = register() {
                report(&self.events, &error);
            }
            ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))
                .map_err(ToastError::Show)?
        };
        let platform = self.platform.insert(platform);
        let xml = XmlDocument::new().map_err(ToastError::Show)?;
        xml.LoadXml(&HSTRING::from(toast_xml(&notice)))
            .map_err(ToastError::Show)?;
        let toast = ToastNotification::CreateToastNotification(&xml).map_err(ToastError::Show)?;
        toast
            .SetTag(&HSTRING::from(notice.key.tag()))
            .and_then(|()| toast.SetGroup(&HSTRING::from(GROUP)))
            .map_err(ToastError::Show)?;
        let id = self.shown.show(notice.key.clone());
        let (shown, events, key) = (
            Arc::clone(&self.shown),
            self.events.clone(),
            notice.key.clone(),
        );
        let activated = TypedEventHandler::<ToastNotification, IInspectable>::new(move |_, _| {
            if let Some(event) = shown.click(&key) {
                let _ = events.unbounded_send(event);
            }
            shown.ended(id);
            Ok(())
        });
        let events = self.events.clone();
        let failed = TypedEventHandler::<ToastNotification, ToastFailedEventArgs>::new(
            move |_, args: Ref<ToastFailedEventArgs>| {
                let reason = args
                    .ok()
                    .and_then(ToastFailedEventArgs::ErrorCode)
                    .map_or_else(|error| error.to_string(), windows::core::HRESULT::message);
                report(&events, &ToastError::Failed(reason));
                Ok(())
            },
        );
        toast
            .Activated(&activated)
            .and_then(|_| toast.Failed(&failed))
            .and_then(|_| platform.Show(&toast))
            .map_err(ToastError::Show)?;
        self.toasts.insert(notice.key, toast);
        Ok(())
    }

    /// Takes the toast shown for `key` out of the Action Center, if one is shown.
    fn withdraw(&mut self, key: &NoticeKey) -> Result<(), ToastError> {
        self.toasts.remove(key);
        if !self.shown.withdraw(key) {
            return Ok(());
        }
        ToastNotificationManager::History()
            .and_then(|history| {
                history.RemoveGroupedTagWithId(
                    &HSTRING::from(key.tag()),
                    &HSTRING::from(GROUP),
                    &HSTRING::from(APP_ID),
                )
            })
            .map_err(ToastError::Withdraw)
    }
}

/// Registers the application id under HKCU unless the MSI registered it for the machine.
fn register() -> Result<(), ToastError> {
    let machine = windows_registry::LOCAL_MACHINE
        .open(REGISTRATION_KEY)
        .is_ok();
    let Some(values) = user_registration(machine) else {
        return Ok(());
    };
    let key = windows_registry::CURRENT_USER
        .create(REGISTRATION_KEY)
        .map_err(ToastError::Register)?;
    values
        .iter()
        .try_for_each(|(name, value)| key.set_string(name, value))
        .map_err(ToastError::Register)
}
