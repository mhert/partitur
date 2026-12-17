//! The desktop notifications of sessions: after each update of the UI the app compares what
//! every session would notify for now, its reason and the notice it shows for it, with what it
//! last saw, and posts or withdraws the session's notice through its notification hub.
//!
//! A session's reason is the first of these events that its project's `notify` list switches
//! on: a permission request of it that waits for the user, a question it has open and a gate
//! it waits at (both only while the session waits for the user, so not while the turn they
//! came in still runs, also not while a permission request of that turn holds the session
//! waiting), an undecided proposal of it, and last the event of its status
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
//!
//! [`SessionNotices`] sees no session, setting or port: it is handed what every session stands
//! at and returns [`NoticeChange`]s, which the router in `app/route/notices.rs` hands to the
//! notification hub in order. The query
//! [`NoticeQuery`](crate::app::notice_standing::NoticeQuery) works out each session's standing.

use std::collections::{HashMap, HashSet};

use crate::ids::SessionId;
use crate::notifications::FocusRule;
use crate::notifier::{Notice, NoticeKey};
use crate::notify_event::NotifyEvent;

/// What the UI does about a [`NotifierEvent`](crate::notifier::NotifierEvent).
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

/// What a session stands at for notifying: the event and its notice, or nothing to tell.
pub(super) type Seen = Option<(NotifyEvent, Notice)>;

/// What the session notices ask of the notification hub, in the order they return them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum NoticeChange {
    /// Post this notice under `rule`.
    Post {
        /// The notice to post.
        notice: Notice,
        /// When the notice shows.
        rule: FocusRule,
    },
    /// Replace the notice held or on screen under this notice's key with it, under `rule`.
    Replace {
        /// The notice that takes the place.
        notice: Notice,
        /// When the notice shows.
        rule: FocusRule,
    },
    /// Withdraw the notice under this key.
    Withdraw(NoticeKey),
}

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

    /// Compares what every session stands at now with what was last seen, as the module
    /// describes, and returns the changes: those for sessions first, in the given order, then
    /// the withdrawals for sessions that left, which are forgotten. `standings` holds every
    /// session that may notify (not archived, project open), in the sessions' order.
    pub(super) fn sync(&mut self, standings: Vec<(SessionId, Seen)>) -> Vec<NoticeChange> {
        let first = !self.started;
        self.started = true;
        self.visited.clear();
        let mut changes = Vec::new();
        for (id, now) in standings {
            self.visited.insert(id.clone());
            let quiet = first && !self.interrupted_at_start.contains(&id);
            let previous = self.known.insert(id.clone(), now.clone());
            if quiet || previous.as_ref() == Some(&now) {
                continue;
            }
            let kept =
                previous.flatten().map(|(event, _)| event) == now.as_ref().map(|(event, _)| *event);
            changes.push(match now {
                None => NoticeChange::Withdraw(NoticeKey::Session(id)),
                Some((_, notice)) if kept => NoticeChange::Replace {
                    notice,
                    rule: FocusRule::WhenAway,
                },
                Some((_, notice)) => NoticeChange::Post {
                    notice,
                    rule: FocusRule::WhenAway,
                },
            });
        }
        self.interrupted_at_start.clear();
        let visited = &self.visited;
        self.known.retain(|id, _| {
            let live = visited.contains(id);
            if !live {
                changes.push(NoticeChange::Withdraw(NoticeKey::Session(id.clone())));
            }
            live
        });
        changes
    }

    /// Withdraws the notice of `session`, which the user opened, and those of its children
    /// whose notice is for a permission request, and counts its standing as seen. `children`
    /// are all sessions whose parent is `session`; `standing` is `None` when the session may
    /// not notify.
    pub(super) fn opened(
        &mut self,
        session: &SessionId,
        children: &[SessionId],
        standing: Option<Seen>,
    ) -> Vec<NoticeChange> {
        let asking = children
            .iter()
            .filter(|child| self.known_event(child) == Some(NotifyEvent::ChildPermission));
        let changes = std::iter::once(session)
            .chain(asking)
            .map(|id| NoticeChange::Withdraw(NoticeKey::Session(id.clone())))
            .collect();
        self.note_seen(session, standing);
        changes
    }

    /// Notes that the history of `session` was just loaded: its `standing` counts as seen,
    /// while what changes after it in the same update still notifies. Before the first sync
    /// nothing is noted, since that sync records every session anyway. `standing` is `None`
    /// when the session may not notify.
    pub(super) fn loaded(&mut self, session: &SessionId, standing: Option<Seen>) {
        if self.started {
            self.note_seen(session, standing);
        }
    }

    /// The session a click on the notice of `notified` opens: the orchestrator of a child whose
    /// notice is for a permission request, as `parent` finds it, and `notified` itself
    /// otherwise, also when `parent` finds none. `parent` is asked only for such a child.
    pub(super) fn to_open(
        &self,
        notified: &SessionId,
        parent: impl FnOnce(&SessionId) -> Option<SessionId>,
    ) -> SessionId {
        Some(notified)
            .filter(|notified| self.known_event(notified) == Some(NotifyEvent::ChildPermission))
            .and_then(parent)
            .unwrap_or_else(|| notified.clone())
    }

    /// The reason `session` was last seen to notify for.
    fn known_event(&self, session: &SessionId) -> Option<NotifyEvent> {
        self.known
            .get(session)
            .and_then(|seen| seen.as_ref())
            .map(|(event, _)| *event)
    }

    /// Records `standing` as what `session` was last seen at, when it may notify.
    fn note_seen(&mut self, session: &SessionId, standing: Option<Seen>) {
        if let Some(seen) = standing {
            self.known.insert(session.clone(), seen);
        }
    }
}

#[cfg(test)]
mod tests;
