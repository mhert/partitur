//! The desktop notifications of sessions: after each update of the UI the app compares what
//! every session would notify for now, its reason and the notice it shows for it, with what it
//! last saw, and posts or withdraws the session's notice through its notification hub.
//!
//! A session's reason is the first of these events that its project's `notify` list switches
//! on: a permission request of it that waits for the user, a question it has open and a gate
//! it waits at (both only while the session waits for the user, so not while the turn they
//! came in still runs), an undecided proposal of it, and last the event of its status
//! (running, done, idle, failed or interrupted; waiting for you has none). A child of an
//! orchestrator names each by its `child_` form. A child whose question or gate waits for its
//! orchestrator, not for the user, has no reason for that wait. While a project's settings
//! cannot be read its sessions switch on every event.
//!
//! A changed reason posts the session's notice, shown only while the window lacks the focus,
//! and a reason that is gone withdraws it. A reason that stays but whose notice reads
//! differently, such as a second permission request or a new title, replaces the notice held
//! or on screen, and posts nothing when none is, so a notice seen or withdrawn does not come
//! back for it. Only the state when the app is asked counts, so several changes between two
//! asks give at most one notice. What already held when Partitur started does not notify: the
//! first ask records every reason without posting, except for the sessions found left in a
//! turn at start and marked interrupted then. Nor does what a session's history brings back
//! when it is loaded, such as an undecided proposal: the load records it as seen, and what
//! changes after it in the same update, such as a prompt that waited for the history, still
//! notifies. A session that is archived, deleted or in a closed project has its notice
//! withdrawn and is forgotten.
//!
//! Opening a session withdraws its notice and those of its children's permission requests,
//! which a click on them opens it for, and counts its reason as seen, so it is not posted
//! again.

use std::collections::{HashMap, HashSet};

use super::App;
use crate::ids::SessionId;
use crate::notifications::FocusRule;
use crate::notifier::{Notice, NoticeKey, Notifier, NotifierEvent};
use crate::notify_event::{NotifyEvent, NotifyEvents};
use crate::project::Project;
use crate::session::{Scope, Session, Status};
use crate::view_model::scope_label;

/// What the UI does about a [`NotifierEvent`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotifierOutcome {
    /// The user clicked the notice for this key; the UI opens what it is about and raises the
    /// window, with the desktop's permission to do so if the click brought one.
    Clicked {
        /// What the clicked notice is about.
        key: NoticeKey,
        /// The click's activation token, passed on unchanged.
        token: Option<String>,
    },
    /// Showing notices failed, for the first time in this run, with the reason to report.
    Report(String),
    /// Nothing to do.
    Nothing,
}

/// What a session notifies for: its reason and the notice it shows for it, or `None`.
type Seen = Option<(NotifyEvent, Notice)>;

/// What the app remembers of the sessions' notices between two syncs.
#[derive(Debug, Default)]
pub(super) struct SessionNotices {
    /// What every session that can notify was last seen to notify for.
    known: HashMap<SessionId, Seen>,
    /// The sessions found left in a turn at start, which the first sync notifies for.
    interrupted_at_start: HashSet<SessionId>,
    /// Whether the first sync ran.
    started: bool,
    /// The sessions the latest sync saw, kept to reuse its memory.
    visited: HashSet<SessionId>,
}

impl SessionNotices {
    /// The state before the first sync, with the sessions marked interrupted at start.
    pub(super) fn new(interrupted_at_start: HashSet<SessionId>) -> Self {
        Self {
            interrupted_at_start,
            ..Self::default()
        }
    }
}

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
            .filter(|notified| self.known_event(notified) == Some(NotifyEvent::ChildPermission))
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
    /// as the module describes. The UI calls it after every update.
    pub fn sync_notifications(&mut self) {
        let first = !self.notices.started;
        self.notices.started = true;
        self.notices.visited.clear();
        let mut effects = Vec::new();
        for session in &self.sessions {
            let Some(project) = notifying_project(&self.projects, session) else {
                continue;
            };
            let id = &session.id;
            self.notices.visited.insert(id.clone());
            let now = self.seen(session, project);
            let quiet = first && !self.notices.interrupted_at_start.contains(id);
            let previous = self.notices.known.insert(id.clone(), now.clone());
            if quiet || previous.as_ref() == Some(&now) {
                continue;
            }
            let kept =
                previous.flatten().map(|(event, _)| event) == now.as_ref().map(|(event, _)| *event);
            effects.extend(match now {
                None => self.notifications.withdraw(&NoticeKey::Session(id.clone())),
                Some((_, notice)) if kept => {
                    self.notifications.replace(notice, FocusRule::WhenAway)
                }
                Some((_, notice)) => self.notifications.post(notice, FocusRule::WhenAway),
            });
        }
        self.notices.interrupted_at_start.clear();
        let visited = &self.notices.visited;
        let notifications = &mut self.notifications;
        self.notices.known.retain(|id, _| {
            let live = visited.contains(id);
            if !live {
                effects.extend(notifications.withdraw(&NoticeKey::Session(id.clone())));
            }
            live
        });
        self.perform_notifier(effects);
    }

    /// Withdraws the notice of `session`, which the user opened, and those of its children's
    /// permission requests, and counts its reason as seen.
    pub(super) fn notices_opened(&mut self, session: &SessionId) {
        let children: Vec<SessionId> = self
            .sessions
            .iter()
            .filter(|child| {
                child.role.parent() == Some(session)
                    && self.known_event(&child.id) == Some(NotifyEvent::ChildPermission)
            })
            .map(|child| child.id.clone())
            .collect();
        for id in std::iter::once(session).chain(&children) {
            let effects = self.notifications.withdraw(&NoticeKey::Session(id.clone()));
            self.perform_notifier(effects);
        }
        self.note_seen(session);
    }

    /// Notes that the history of `session` was just loaded: what it brought back counts as
    /// seen, while what changes after it in the same update still notifies. Before the first
    /// sync nothing is noted, since that sync records every session anyway.
    pub(super) fn notices_loaded(&mut self, session: &SessionId) {
        if self.notices.started {
            self.note_seen(session);
        }
    }

    /// Records what `session` notifies for now as seen, when it can notify.
    fn note_seen(&mut self, session: &SessionId) {
        let seen = self
            .sessions
            .iter()
            .find(|seen| &seen.id == session)
            .and_then(|seen| {
                notifying_project(&self.projects, seen).map(|project| self.seen(seen, project))
            });
        if let Some(seen) = seen {
            self.notices.known.insert(session.clone(), seen);
        }
    }

    /// The reason `session` was last seen to notify for.
    fn known_event(&self, session: &SessionId) -> Option<NotifyEvent> {
        self.notices
            .known
            .get(session)
            .and_then(|seen| seen.as_ref())
            .map(|(event, _)| *event)
    }

    /// What `session` of `project` notifies for now: its reason with its notice.
    fn seen(&self, session: &Session, project: &Project) -> Seen {
        self.reason(session).map(|event| {
            let key = NoticeKey::Session(session.id.clone());
            (event, self.notice(session, project, event, key))
        })
    }

    /// The first event of `session` that its `notify` list switches on, as the module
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
