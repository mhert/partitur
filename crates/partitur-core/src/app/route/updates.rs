//! Routes the check for a newer release: hands the time to [`UpdateCheck`] and performs the
//! effects it returns on the updates port, the store queue and the notification hub.
//!
//! [`UpdateCheck`]: crate::app::updates::UpdateCheck

use semver::Version;

use crate::app::App;
use crate::app::updates::UpdateEffect;
use crate::link_opener::LinkOpener;
use crate::store::StoreCommand;
use crate::updates::{UpdateNotice, Updates, UpdatesEvent};

impl App {
    /// Provides the check for a newer release, for the running `running` version. The
    /// first check is due [`FIRST_CHECK_AFTER`] seconds from now.
    ///
    /// [`FIRST_CHECK_AFTER`]: crate::app::updates::FIRST_CHECK_AFTER
    pub fn set_updates(&mut self, updates: Box<dyn Updates>, running: Version) {
        self.updates_port = updates;
        let now = self.clock.now();
        self.updates.start(running, now);
    }

    /// Switches the check on or off while the app runs, as `update_check` says. Switching it
    /// on from off makes the first check due [`FIRST_CHECK_AFTER`] seconds from now. Switching
    /// it off forgets the known release, so no notice shows, withdraws the notification and
    /// gives up on a check in flight. Setting the state it already has changes nothing.
    ///
    /// [`FIRST_CHECK_AFTER`]: crate::app::updates::FIRST_CHECK_AFTER
    pub fn set_update_check(&mut self, enabled: bool) {
        let now = self.clock.now();
        let effects = self.updates.set_enabled(enabled, now);
        self.perform_updates(effects);
    }

    /// Starts the check when one is due and none is in flight. The UI calls it on a timer.
    pub fn tick(&mut self) {
        let now = self.clock.now();
        let effects = self.updates.tick(now);
        self.perform_updates(effects);
    }

    /// Takes up the outcome of a check, as [the module](crate::app::updates) describes.
    pub fn apply_updates_event(&mut self, event: UpdatesEvent) {
        let now = self.clock.now();
        let effects = self.updates.answered(event, now);
        self.perform_updates(effects);
    }

    /// The newer release to tell the user about, unless they dismissed it.
    #[must_use]
    pub fn update_notice(&self) -> Option<UpdateNotice> {
        self.updates.notice()
    }

    /// Hides the notice for the release it shows, and every older one, and withdraws its
    /// notification. Does nothing while no notice shows.
    pub fn dismiss_update(&mut self) {
        let effects = self.updates.dismiss();
        self.perform_updates(effects);
    }

    /// What opens the release page of the notice: the global link opener, else the system's
    /// handler, and the page's address. `None` while no notice shows.
    #[must_use]
    pub fn update_link(&self) -> Option<(LinkOpener, String)> {
        let notice = self.updates.notice()?;
        let opener = self
            .settings
            .global()
            .layer
            .link_opener()
            .cloned()
            .unwrap_or_default();
        Some((opener, notice.url))
    }

    /// Performs each effect of the update check, in order: a check goes to the updates port,
    /// a dismissal to the store queue, and a notice to the notification hub and on to the
    /// notifier.
    fn perform_updates(&mut self, effects: Vec<UpdateEffect>) {
        for effect in effects {
            match effect {
                UpdateEffect::Check => self.updates_port.check(),
                UpdateEffect::SaveDismissed(version) => {
                    self.queue.send(StoreCommand::SaveDismissedUpdate(version));
                }
                UpdateEffect::Post { notice, rule } => {
                    let effects = self.notifications.post(notice, rule);
                    self.perform_notifier(effects);
                }
                UpdateEffect::Withdraw(key) => {
                    let effects = self.notifications.withdraw(&key);
                    self.perform_notifier(effects);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
