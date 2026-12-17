//! Where a session stands for its desktop notice: which sessions may notify, the reason each
//! notifies for and the notice it shows for it, as `app/notices.rs` describes. The rules are
//! the query [`NoticeQuery`] over shared references to the sessions, the settings, the
//! permission requests, the undecided proposals and the state of the turns; it asks
//! [`Standing`] whether a session waits for its orchestrator and what it has open. The text of
//! a notice is written in one place, the pure function [`notice_of`]. The router in
//! `app/route/notices.rs` builds the query, asks it and hands the answers to
//! [`SessionNotices`](crate::app::notices::SessionNotices).

use crate::app::notices::Seen;
use crate::app::permissions::Permissions;
use crate::app::sessions::Sessions;
use crate::app::settings::Settings;
use crate::app::standing::Standing;
use crate::app::turns::Turns;
use crate::app::undecided::Undecided;
use crate::ids::SessionId;
use crate::notifier::{Notice, NoticeKey};
use crate::notify_event::{NotifyEvent, NotifyEvents};
use crate::project::Project;
use crate::session::{Session, Status};
use crate::view_model::scope_label;

/// The rules about a session's notice over the components they read: which sessions may
/// notify, the reason of each and its notice.
pub(super) struct NoticeQuery<'a> {
    sessions: &'a Sessions,
    settings: &'a Settings,
    permissions: &'a Permissions,
    undecided: &'a Undecided,
    standing: Standing<'a>,
}

impl<'a> NoticeQuery<'a> {
    /// The query over `sessions`, the `settings`, their `permissions`, their `undecided`
    /// proposals and their `turns`.
    pub(super) fn new(
        sessions: &'a Sessions,
        settings: &'a Settings,
        permissions: &'a Permissions,
        undecided: &'a Undecided,
        turns: &'a Turns,
    ) -> Self {
        Self {
            sessions,
            settings,
            permissions,
            undecided,
            standing: Standing::new(sessions, permissions, undecided, turns),
        }
    }

    /// Every session that may notify, in the sessions' order, with what it stands at now: a
    /// session that is not archived and whose project exists and is open.
    pub(super) fn standings(&self) -> Vec<(SessionId, Seen)> {
        self.sessions
            .all()
            .iter()
            .filter_map(|session| {
                notifying_project(self.sessions.projects(), session)
                    .map(|project| (session.id.clone(), self.seen(session, project)))
            })
            .collect()
    }

    /// What `session` stands at now, or `None` when it is unknown or may not notify.
    pub(super) fn standing(&self, session: &SessionId) -> Option<Seen> {
        self.sessions.get(session).and_then(|seen| {
            notifying_project(self.sessions.projects(), seen)
                .map(|project| self.seen(seen, project))
        })
    }

    /// What `session` of `project` notifies for now: its reason with its notice.
    fn seen(&self, session: &Session, project: &Project) -> Seen {
        self.reason(session).map(|event| {
            let asked_title = self.permissions.asked_title(&session.id);
            (event, notice_of(session, project, event, asked_title))
        })
    }

    /// The first event of `session` that its `notify` list switches on, as `app/notices.rs`
    /// describes.
    fn reason(&self, session: &Session) -> Option<NotifyEvent> {
        let id = &session.id;
        // A question or gate counts only once the session waits for the user, not while the
        // turn it came in still runs, also not when a permission request of that turn holds
        // the session at `WaitingForYou`, and not when its orchestrator decides it.
        let waits = session.status == Status::WaitingForYou
            && !self.standing.turn_open(id).unwrap_or(true)
            && !self.standing.waits_for_orchestrator(id);
        let events = self.notify_events(session);
        let child = session.role.parent().is_some();
        // Each event as a session's and as a child's; a child proposes nothing.
        [
            self.permissions
                .asked_title(id)
                .map(|_| (NotifyEvent::Permission, NotifyEvent::ChildPermission)),
            (waits && self.standing.question_open(id))
                .then_some((NotifyEvent::Question, NotifyEvent::ChildQuestion)),
            (waits && self.standing.gate_open(id).is_some())
                .then_some((NotifyEvent::Gate, NotifyEvent::ChildGate)),
            self.undecided
                .any_of(id)
                .then_some((NotifyEvent::Proposal, NotifyEvent::Proposal)),
            status_event(session.status),
        ]
        .into_iter()
        .flatten()
        .map(|(own, childs)| if child { childs } else { own })
        .find(|event| events.contains(*event))
    }

    /// The events the `notify` setting switches on for `session`, from its project's settings
    /// and its repository ([`Settings::notify_events`]).
    fn notify_events(&self, session: &Session) -> NotifyEvents {
        self.settings
            .notify_events(&session.project, session.scope.repository())
    }
}

/// The notice of `session` of `project` for `event`, keyed by the session and titled like it.
/// Its body names the project, and the repository after it for a session of one, then what
/// the session does; a permission request reads with `asked_title`, the title of the request,
/// and an orchestrator's proposal reads as a split.
fn notice_of(
    session: &Session,
    project: &Project,
    event: NotifyEvent,
    asked_title: Option<&str>,
) -> Notice {
    let repository = scope_label(project, &session.scope);
    let place = if repository.is_empty() {
        project.name.clone()
    } else {
        format!("{} · {repository}", project.name)
    };
    let what = match event {
        NotifyEvent::Permission | NotifyEvent::ChildPermission => {
            format!("asks permission: {}", asked_title.unwrap_or_default())
        }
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
        key: NoticeKey::Session(session.id.clone()),
        summary: session.title.clone(),
        body: format!("{place} — {what}"),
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
