//! Routes the effects of the notification hub to the notifier port.

use crate::app::App;
use crate::app::notifications::NotifierEffect;

impl App {
    /// Hands each effect of the notification hub to the notifier, in order.
    pub(in crate::app) fn perform_notifier(&mut self, effects: Vec<NotifierEffect>) {
        for effect in effects {
            match effect {
                NotifierEffect::Show(notice) => self.notifier.show(notice),
                NotifierEffect::Withdraw(key) => self.notifier.withdraw(&key),
            }
        }
    }
}
