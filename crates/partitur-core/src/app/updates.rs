//! The check for a newer release of Partitur.
//!
//! Once [`App::set_updates`] provides the check with the running version, the first check
//! is due a minute after that, each later one a day after the previous one answered, and
//! an hour after one that failed, so a start without a network does not cost a day.
//! [`App::set_update_check`] switches it on and off while the app runs; switching on starts the
//! minute again. [`App::tick`] starts a due check, and never while another is in flight, so an
//! overdue check starts once. While the check is off nothing starts, every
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
//! The dismissed version is kept through the store: [`App::load`] reads it and hands the text
//! to [`UpdateCheck::new`], and dismissing returns a write of it. A version that cannot be read,
//! or is no version, counts as none dismissed, and a failed write shows in the error bar while
//! the dismissal still holds.
//!
//! The check sees no port and no clock: it is handed the time in Unix seconds and returns
//! [`UpdateEffect`]s, which the router in `app/route/updates.rs` performs in order.
//!
//! [`App::set_updates`]: super::App::set_updates
//! [`App::set_update_check`]: super::App::set_update_check
//! [`App::tick`]: super::App::tick
//! [`App::load`]: super::App::load

use semver::Version;

use crate::notifications::FocusRule;
use crate::notifier::{Notice, NoticeKey};
use crate::updates::{Release, UpdateNotice, UpdatesEvent};

/// Seconds from switching the check on to its first check.
pub const FIRST_CHECK_AFTER: u64 = 60;
/// Seconds from an answered check to the next one.
pub const CHECK_EVERY: u64 = 86_400;
/// Seconds from a failed check to the next one.
pub const RETRY_AFTER: u64 = 3_600;

/// What the check asks to happen outside it, in the order it returns them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum UpdateEffect {
    /// Ask the port for the latest release.
    Check,
    /// Queue the write of the dismissed version.
    SaveDismissed(String),
    /// Post this notice under `rule`.
    Post {
        /// The notice to post.
        notice: Notice,
        /// When the notice shows.
        rule: FocusRule,
    },
    /// Withdraw the notification under this key.
    Withdraw(NoticeKey),
}

/// What the app remembers of the check for a newer release.
pub(super) struct UpdateCheck {
    /// The running version, or `None` while there is no way to check.
    running: Option<Version>,
    /// Whether the user wants the check. It starts on, so [`UpdateCheck::start`] alone checks.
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
    /// A check that is not started, on, with nothing known. `dismissed` is the stored text of
    /// the dismissed version; text that is no version counts as none.
    pub(super) fn new(dismissed: Option<String>) -> Self {
        Self {
            running: None,
            enabled: true,
            due: 0,
            in_flight: false,
            known: None,
            dismissed: dismissed.and_then(|text| Version::parse(&text).ok()),
            announced: None,
        }
    }

    /// Starts the check for the `running` version at `now`. The first check is due
    /// [`FIRST_CHECK_AFTER`] seconds from `now`, and a check in flight is given up.
    pub(super) fn start(&mut self, running: Version, now: u64) {
        self.running = Some(running);
        self.due = now + FIRST_CHECK_AFTER;
        self.in_flight = false;
    }

    /// Switches the check on or off at `now`, as `enabled` says. Switching it on from off
    /// makes the first check due [`FIRST_CHECK_AFTER`] seconds from `now`. Switching it off
    /// forgets the known release, so no notice shows, gives up on a check in flight and
    /// withdraws the notification. Setting the state it already has changes nothing.
    pub(super) fn set_enabled(&mut self, enabled: bool, now: u64) -> Vec<UpdateEffect> {
        if enabled == self.enabled {
            return Vec::new();
        }
        self.enabled = enabled;
        if enabled {
            self.due = now + FIRST_CHECK_AFTER;
            Vec::new()
        } else {
            self.known = None;
            self.in_flight = false;
            vec![UpdateEffect::Withdraw(NoticeKey::Update)]
        }
    }

    /// Starts the check when one is due at `now` and none is in flight.
    pub(super) fn tick(&mut self, now: u64) -> Vec<UpdateEffect> {
        if self.running.is_none() || !self.enabled || self.in_flight || now < self.due {
            return Vec::new();
        }
        self.in_flight = true;
        vec![UpdateEffect::Check]
    }

    /// Takes up the outcome of a check that arrived at `now`, as the module describes.
    pub(super) fn answered(&mut self, event: UpdatesEvent, now: u64) -> Vec<UpdateEffect> {
        let Some(running) = self.running.clone() else {
            return Vec::new();
        };
        if !self.enabled {
            return Vec::new();
        }
        self.in_flight = false;
        let release = match event {
            UpdatesEvent::Latest(release) => {
                self.due = now + CHECK_EVERY;
                release
            }
            UpdatesEvent::Failed(_) => {
                self.due = now + RETRY_AFTER;
                return Vec::new();
            }
        };
        if release.version <= running || !release.version.pre.is_empty() {
            return Vec::new();
        }
        self.known = Some(release);
        let Some(notice) = self.notice() else {
            return Vec::new();
        };
        if self
            .announced
            .as_ref()
            .is_some_and(|announced| notice.version <= *announced)
        {
            return Vec::new();
        }
        self.announced = Some(notice.version.clone());
        vec![UpdateEffect::Post {
            notice: Notice {
                key: NoticeKey::Update,
                summary: format!("Partitur {} is available", notice.version),
                body: "Click to open the release page.".to_owned(),
            },
            rule: FocusRule::WhenAway,
        }]
    }

    /// The known release, unless the user dismissed it.
    pub(super) fn notice(&self) -> Option<UpdateNotice> {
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

    /// Hides the notice for the release it shows, and every older one: saves the dismissed
    /// version, then withdraws the notification. Does nothing while no notice shows.
    pub(super) fn dismiss(&mut self) -> Vec<UpdateEffect> {
        let Some(notice) = self.notice() else {
            return Vec::new();
        };
        let save = UpdateEffect::SaveDismissed(notice.version.to_string());
        self.dismissed = Some(notice.version);
        vec![save, UpdateEffect::Withdraw(NoticeKey::Update)]
    }
}

#[cfg(test)]
mod tests;
