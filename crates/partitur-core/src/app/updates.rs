//! The check for a newer release of Partitur.
//!
//! Once [`App::set_updates`] provides the check with the running version, the first check
//! is due a minute after that, each later one a day after the previous one answered, and
//! an hour after one that failed, so a start without a network does not cost a day. [`App::set_update_check`] switches it on and off while the
//! app runs; switching on starts the minute again. [`App::tick`] starts a due check, and never while another is
//! in flight, so an overdue check starts once. While the check is off nothing starts, every
//! answer is ignored and no release is known.
//!
//! A release counts as newer only when its version is strictly greater than the running one
//! and has no pre-release part. An answer that counts replaces the release the app knows; any
//! other answer, and a failure, leaves it as it is. The notice shows while the known release
//! is newer than the one the user dismissed, so a dismissal hides that version and any older
//! one, and a newer release shows again.
//!
//! A counting answer whose notice shows posts a desktop notification when the window is away,
//! once per version: the version counts as announced whether or not the notification was shown,
//! so it does not pop up later for the same release. Dismissing the notice withdraws the
//! notification.
//!
//! The dismissed version is kept through the store: [`App::load`] reads it, and dismissing
//! queues a write of it. A version that cannot be read, or is no version, counts as none
//! dismissed, and a failed write shows in the error bar while the dismissal still holds.

use semver::Version;

use super::App;
use crate::link_opener::LinkOpener;
use crate::notifications::FocusRule;
use crate::notifier::{Notice, NoticeKey};
use crate::store::{Store, StoreCommand};
use crate::updates::{NoUpdates, Release, UpdateNotice, Updates, UpdatesEvent};

/// Seconds from switching the check on to its first check.
pub const FIRST_CHECK_AFTER: u64 = 60;
/// Seconds from an answered check to the next one.
pub const CHECK_EVERY: u64 = 86_400;
/// Seconds from a failed check to the next one.
pub const RETRY_AFTER: u64 = 3_600;

/// What the app remembers of the check for a newer release.
pub(super) struct UpdateCheck {
    /// Where checks go.
    port: Box<dyn Updates>,
    /// The running version, or `None` while there is no way to check.
    running: Option<Version>,
    /// Whether the user wants the check. It starts on, so [`App::set_updates`] alone checks.
    enabled: bool,
    /// When the next check is due, in Unix seconds.
    due: u64,
    /// Whether a check was started and not answered yet.
    in_flight: bool,
    /// The newest release that counted.
    known: Option<Release>,
    /// The newest version the user dismissed.
    dismissed: Option<Version>,
    /// The newest version a notification was posted for.
    announced: Option<Version>,
}

impl UpdateCheck {
    /// A check that is off.
    pub(super) fn new() -> Self {
        Self {
            port: Box::new(NoUpdates),
            running: None,
            enabled: true,
            due: 0,
            in_flight: false,
            known: None,
            dismissed: None,
            announced: None,
        }
    }

    /// A check that is off, with the dismissal the store holds. A dismissal that cannot be
    /// read, or is no version, counts as none.
    pub(super) fn load(store: &dyn Store) -> Self {
        let dismissed = store
            .load_dismissed_update()
            .ok()
            .flatten()
            .and_then(|text| Version::parse(&text).ok());
        Self {
            dismissed,
            ..Self::new()
        }
    }

    /// The known release, unless the user dismissed it.
    fn notice(&self) -> Option<UpdateNotice> {
        let release = self.known.as_ref()?;
        if self
            .dismissed
            .as_ref()
            .is_some_and(|dismissed| release.version <= *dismissed)
        {
            return None;
        }
        Some(UpdateNotice {
            version: release.version.clone(),
            url: release.url.clone(),
        })
    }
}

impl App {
    /// Provides the check for a newer release, for the running `running` version. The
    /// first check is due [`FIRST_CHECK_AFTER`] seconds from now.
    pub fn set_updates(&mut self, updates: Box<dyn Updates>, running: Version) {
        self.updates.port = updates;
        self.updates.running = Some(running);
        self.updates.due = self.clock.now() + FIRST_CHECK_AFTER;
        self.updates.in_flight = false;
    }

    /// Switches the check on or off while the app runs, as `update_check` says. Switching it
    /// on from off makes the first check due [`FIRST_CHECK_AFTER`] seconds from now. Switching
    /// it off forgets the known release, so no notice shows, withdraws the notification and
    /// gives up on a check in flight. Setting the state it already has changes nothing.
    pub fn set_update_check(&mut self, enabled: bool) {
        if enabled == self.updates.enabled {
            return;
        }
        self.updates.enabled = enabled;
        if enabled {
            self.updates.due = self.clock.now() + FIRST_CHECK_AFTER;
        } else {
            self.updates.known = None;
            self.updates.in_flight = false;
            let effects = self.notifications.withdraw(&NoticeKey::Update);
            self.perform_notifier(effects);
        }
    }

    /// Starts the check when one is due and none is in flight. The UI calls it on a timer.
    pub fn tick(&mut self) {
        if self.updates.running.is_none()
            || !self.updates.enabled
            || self.updates.in_flight
            || self.clock.now() < self.updates.due
        {
            return;
        }
        self.updates.in_flight = true;
        self.updates.port.check();
    }

    /// Takes up the outcome of a check, as the module describes.
    pub fn apply_updates_event(&mut self, event: UpdatesEvent) {
        let Some(running) = self.updates.running.clone() else {
            return;
        };
        if !self.updates.enabled {
            return;
        }
        self.updates.in_flight = false;
        let release = match event {
            UpdatesEvent::Latest(release) => {
                self.updates.due = self.clock.now() + CHECK_EVERY;
                release
            }
            UpdatesEvent::Failed(_) => {
                self.updates.due = self.clock.now() + RETRY_AFTER;
                return;
            }
        };
        if release.version <= running || !release.version.pre.is_empty() {
            return;
        }
        self.updates.known = Some(release);
        let Some(notice) = self.updates.notice() else {
            return;
        };
        if self
            .updates
            .announced
            .as_ref()
            .is_some_and(|announced| notice.version <= *announced)
        {
            return;
        }
        self.updates.announced = Some(notice.version.clone());
        let effects = self.notifications.post(
            Notice {
                key: NoticeKey::Update,
                summary: format!("Partitur {} is available", notice.version),
                body: "Click to open the release page.".to_owned(),
            },
            FocusRule::WhenAway,
        );
        self.perform_notifier(effects);
    }

    /// The newer release to tell the user about, unless they dismissed it.
    #[must_use]
    pub fn update_notice(&self) -> Option<UpdateNotice> {
        self.updates.notice()
    }

    /// Hides the notice for the release it shows, and every older one, and withdraws its
    /// notification. Does nothing while no notice shows.
    pub fn dismiss_update(&mut self) {
        let Some(notice) = self.updates.notice() else {
            return;
        };
        self.queue.send(StoreCommand::SaveDismissedUpdate(
            notice.version.to_string(),
        ));
        self.updates.dismissed = Some(notice.version);
        let effects = self.notifications.withdraw(&NoticeKey::Update);
        self.perform_notifier(effects);
    }

    /// What opens the release page of the notice: the global link opener, else the system's
    /// handler, and the page's address. `None` while no notice shows.
    #[must_use]
    pub fn update_link(&self) -> Option<(LinkOpener, String)> {
        let notice = self.updates.notice()?;
        let opener = self.global.layer.link_opener().cloned().unwrap_or_default();
        Some((opener, notice.url))
    }
}

#[cfg(test)]
mod tests;
