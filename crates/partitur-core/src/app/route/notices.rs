//! Routes the notices: works out what every session stands at, hands it to
//! [`SessionNotices`], passes the changes it returns and the UI's own notices to the
//! notification hub, and hands the hub's effects to the notifier port.
//!
//! [`SessionNotices`]: crate::app::notices::SessionNotices

use crate::app::App;
use crate::app::NotifierOutcome;
use crate::app::notices::{NoticeChange, Seen};
use crate::app::notifications::NotifierEffect;
use crate::ids::SessionId;
use crate::notifications::FocusRule;
use crate::notifier::{Notice, NoticeKey, Notifier, NotifierEvent};
use crate::notify_event::{NotifyEvent, NotifyEvents};
use crate::project::Project;
use crate::session::{Scope, Session, Status};
use crate::view_model::scope_label;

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
        Some(notified)
            .filter(|notified| {
                self.notices.known_event(notified) == Some(NotifyEvent::ChildPermission)
            })
            .and_then(|_| self.session(notified).ok())
            .and_then(|session| session.role.parent().cloned())
            .unwrap_or_else(|| notified.clone())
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
        let standings = self
            .sessions
            .iter()
            .filter_map(|session| {
                notifying_project(&self.projects, session)
                    .map(|project| (session.id.clone(), self.seen(session, project)))
            })
            .collect();
        let changes = self.notices.sync(standings);
        self.perform_notices(changes);
    }

    /// Withdraws the notice of `session`, which the user opened, and those of its children's
    /// permission requests, and counts its reason as seen.
    pub(in crate::app) fn notices_opened(&mut self, session: &SessionId) {
        let children: Vec<SessionId> = self
            .sessions
            .iter()
            .filter(|child| child.role.parent() == Some(session))
            .map(|child| child.id.clone())
            .collect();
        let standing = self.standing(session);
        let changes = self.notices.opened(session, &children, standing);
        self.perform_notices(changes);
    }

    /// Notes that the history of `session` was just loaded: what it brought back counts as
    /// seen, while what changes after it in the same update still notifies.
    pub(in crate::app) fn notices_loaded(&mut self, session: &SessionId) {
        let standing = self.standing(session);
        self.notices.loaded(session, standing);
    }

    /// Hands each change of the session notices to the notification hub, in order, and each
    /// effect the hub returns on to the notifier.
    fn perform_notices(&mut self, changes: Vec<NoticeChange>) {
        for change in changes {
            let effects = match change {
                NoticeChange::Post(notice) => self.notifications.post(notice, FocusRule::WhenAway),
                NoticeChange::Replace(notice) => {
                    self.notifications.replace(notice, FocusRule::WhenAway)
                }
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

    // What follows works out a session's standing for notifying. It reads the sessions,
    // settings and permissions, which are not components yet; in phase 5, when they are, it
    // becomes a pure query.

    /// What `session` stands at now, or `None` when it is unknown or may not notify.
    fn standing(&self, session: &SessionId) -> Option<Seen> {
        self.sessions
            .iter()
            .find(|seen| &seen.id == session)
            .and_then(|seen| {
                notifying_project(&self.projects, seen).map(|project| self.seen(seen, project))
            })
    }

    /// What `session` of `project` notifies for now: its reason with its notice.
    fn seen(&self, session: &Session, project: &Project) -> Seen {
        self.reason(session).map(|event| {
            let key = NoticeKey::Session(session.id.clone());
            (event, self.notice(session, project, event, key))
        })
    }

    /// The first event of `session` that its `notify` list switches on, as `app/notices.rs`
    /// describes.
    fn reason(&self, session: &Session) -> Option<NotifyEvent> {
        let id = &session.id;
        // A question or gate counts only once the session waits for the user, not while the
        // turn it came in still runs, and not when its orchestrator decides it.
        let waits = session.status == Status::WaitingForYou && !self.waits_for_orchestrator(id);
        let events = self.notify_events(session);
        let child = session.role.parent().is_some();
        // Each event as a session's and as a child's; a child proposes nothing.
        [
            self.asked_title(id)
                .map(|_| (NotifyEvent::Permission, NotifyEvent::ChildPermission)),
            (waits && self.question_open(id))
                .then_some((NotifyEvent::Question, NotifyEvent::ChildQuestion)),
            (waits && self.gate_open(id).is_some())
                .then_some((NotifyEvent::Gate, NotifyEvent::ChildGate)),
            self.awaits_decision(id)
                .then_some((NotifyEvent::Proposal, NotifyEvent::Proposal)),
            status_event(session.status),
        ]
        .into_iter()
        .flatten()
        .map(|(own, childs)| if child { childs } else { own })
        .find(|event| events.contains(*event))
    }

    /// The events the `notify` setting switches on for `session`, every event while its
    /// project's settings are in error.
    fn notify_events(&self, session: &Session) -> NotifyEvents {
        let repository = match &session.scope {
            Scope::Project => None,
            Scope::Repository(repository) => Some(repository),
        };
        match self.settings.get(&session.project) {
            Some(Ok(settings)) => settings.notify(&self.global.layer, repository),
            Some(Err(_)) | None => NotifyEvents::default(),
        }
    }

    /// The title of the first permission request of `session` that waits for the user.
    fn asked_title(&self, session: &SessionId) -> Option<&str> {
        self.permissions
            .asked
            .iter()
            .find(|(asked, _, _)| asked == session)
            .map(|(_, _, title)| title.as_str())
    }

    /// The notice of `session` of `project` for `event`, under `key`.
    fn notice(
        &self,
        session: &Session,
        project: &Project,
        event: NotifyEvent,
        key: NoticeKey,
    ) -> Notice {
        let repository = scope_label(project, &session.scope);
        let place = if repository.is_empty() {
            project.name.clone()
        } else {
            format!("{} · {repository}", project.name)
        };
        let what = match event {
            NotifyEvent::Permission | NotifyEvent::ChildPermission => format!(
                "asks permission: {}",
                self.asked_title(&session.id).unwrap_or_default()
            ),
            NotifyEvent::Question | NotifyEvent::ChildQuestion => "has a question".into(),
            NotifyEvent::Gate | NotifyEvent::ChildGate => "waits at a gate".into(),
            NotifyEvent::Proposal if session.role.is_orchestrator() => "proposes a split".into(),
            NotifyEvent::Proposal => "proposes a session".into(),
            NotifyEvent::Running | NotifyEvent::ChildRunning => "is running".into(),
            NotifyEvent::Done | NotifyEvent::ChildDone => "finished its turn".into(),
            NotifyEvent::Idle | NotifyEvent::ChildIdle => "is idle".into(),
            NotifyEvent::Failed | NotifyEvent::ChildFailed => "failed".into(),
            NotifyEvent::Interrupted | NotifyEvent::ChildInterrupted => "was interrupted".into(),
        };
        Notice {
            key,
            summary: session.title.clone(),
            body: format!("{place} — {what}"),
        }
    }
}

/// The open project of `session` when the session can notify: it is not archived and its
/// project is open.
fn notifying_project<'a>(projects: &'a [Project], session: &Session) -> Option<&'a Project> {
    if session.archived.is_some() {
        return None;
    }
    projects
        .iter()
        .find(|project| project.id == session.project && !project.closed)
}

/// The event of `status`, as a session's and as a child's; waiting for you has none, since
/// what it waits for has its own.
fn status_event(status: Status) -> Option<(NotifyEvent, NotifyEvent)> {
    match status {
        Status::Running => Some((NotifyEvent::Running, NotifyEvent::ChildRunning)),
        Status::Done => Some((NotifyEvent::Done, NotifyEvent::ChildDone)),
        Status::Idle => Some((NotifyEvent::Idle, NotifyEvent::ChildIdle)),
        Status::Failed => Some((NotifyEvent::Failed, NotifyEvent::ChildFailed)),
        Status::Interrupted => Some((NotifyEvent::Interrupted, NotifyEvent::ChildInterrupted)),
        Status::WaitingForYou => None,
    }
}

#[cfg(test)]
mod tests;
