//! Routes the notices: asks [`NoticeQuery`] what every session stands at, hands it to
//! [`SessionNotices`], passes the changes it returns and the UI's own notices to the
//! notification hub, and hands the hub's effects to the notifier port.
//!
//! [`NoticeQuery`]: crate::app::notice_standing::NoticeQuery
//! [`SessionNotices`]: crate::app::notices::SessionNotices

use crate::app::App;
use crate::app::NotifierOutcome;
use crate::app::notices::NoticeChange;
use crate::app::notifications::NotifierEffect;
use crate::ids::SessionId;
use crate::notifications::FocusRule;
use crate::notifier::{Notice, NoticeKey, Notifier, NotifierEvent};

impl App {
    /// Swaps the notifier the app's notices go to; later notices go to the new one.
    pub fn set_notifier(&mut self, notifier: Box<dyn Notifier>) {
        self.notifier = notifier;
    }

    /// Records whether the window has the focus. While it has, no session notifies.
    pub fn set_window_focused(&mut self, focused: bool) {
        let effects = self.notifications.set_focused(focused);
        self.perform_notifier(effects);
    }

    /// Whether a notice was shown since the last call, so the UI asks the desktop to draw the
    /// user's attention to the window.
    pub fn take_attention_request(&mut self) -> bool {
        self.notifications.take_attention()
    }

    /// Takes up what the notifier reported: a click is handed back for the UI to open, with its
    /// activation token unchanged, and a failure is reported the first time only.
    pub fn apply_notifier_event(&mut self, event: NotifierEvent) -> NotifierOutcome {
        match event {
            NotifierEvent::Clicked { key, token } => NotifierOutcome::Clicked { key, token },
            NotifierEvent::Failed(error) => self
                .notifications
                .failed(error)
                .map_or(NotifierOutcome::Nothing, NotifierOutcome::Report),
        }
    }

    /// The session a click on the notice of `notified` opens: the orchestrator of a child
    /// whose notice is for a permission request, and `notified` itself otherwise.
    pub fn session_to_open(&self, notified: &SessionId) -> SessionId {
        self.notices.to_open(notified, |child| {
            self.session(child)
                .ok()
                .and_then(|session| session.role.parent().cloned())
        })
    }

    /// Posts a notice of the UI's own under `rule`.
    pub fn post_notice(&mut self, notice: Notice, rule: FocusRule) {
        let effects = self.notifications.post(notice, rule);
        self.perform_notifier(effects);
    }

    /// Withdraws the notice for `key`.
    pub fn withdraw_notice(&mut self, key: &NoticeKey) {
        let effects = self.notifications.withdraw(key);
        self.perform_notifier(effects);
    }

    /// Posts or withdraws each session's notice as its reason changed since the last sync,
    /// as `app/notices.rs` describes. The UI calls it after every update.
    pub fn sync_notifications(&mut self) {
        let standings = self.notice_query().standings();
        let changes = self.notices.sync(standings);
        self.perform_notices(changes);
    }

    /// Withdraws the notice of `session`, which the user opened, and those of its children's
    /// permission requests, and counts its reason as seen.
    pub(in crate::app) fn notices_opened(&mut self, session: &SessionId) {
        let children: Vec<SessionId> = self
            .sessions
            .children(session)
            .map(|child| child.id.clone())
            .collect();
        let standing = self.notice_query().standing(session);
        let changes = self.notices.opened(session, &children, standing);
        self.perform_notices(changes);
    }

    /// Notes that the history of `session` was just loaded: what it brought back counts as
    /// seen, while what changes after it in the same update still notifies.
    pub(in crate::app) fn notices_loaded(&mut self, session: &SessionId) {
        let standing = self.notice_query().standing(session);
        self.notices.loaded(session, standing);
    }

    /// Hands each change of the session notices to the notification hub, in order, and each
    /// effect the hub returns on to the notifier.
    fn perform_notices(&mut self, changes: Vec<NoticeChange>) {
        for change in changes {
            let effects = match change {
                NoticeChange::Post { notice, rule } => self.notifications.post(notice, rule),
                NoticeChange::Replace { notice, rule } => self.notifications.replace(notice, rule),
                NoticeChange::Withdraw(key) => self.notifications.withdraw(&key),
            };
            self.perform_notifier(effects);
        }
    }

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

#[cfg(test)]
mod tests;
