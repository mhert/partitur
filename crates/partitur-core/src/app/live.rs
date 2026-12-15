//! What `App` keeps in memory about each session's turn in this process. A [`LiveSession`]
//! holds who started its turn, the prompts Partitur deferred for it, whether its latest turn
//! was stopped and the settings that applied when a turn ended. A session without an entry has
//! none of these: each field's empty value means the same as no entry.
//!
//! The link to the session's agent (its options, whether it is attached, the prompts waiting
//! for it, a pending model change, its unanswered option changes and its background tasks) is
//! kept apart, in [`Agents`](super::agents::Agents). The session's transcript, as far as it is
//! loaded, and its load are kept apart, in [`Transcripts`](super::transcripts::Transcripts),
//! and so are the files its first prompt and its Env tab draw on, with the read of them on its
//! way, in [`Contexts`](super::contexts::Contexts), and its undecided proposals of children and
//! of settings, in [`Undecided`](super::undecided::Undecided). The permission requests waiting
//! for an answer, with the status a session returns to once they are answered, and the
//! unanswered backend requests are kept apart too, in
//! [`Permissions`](super::permissions::Permissions) and
//! [`Requests`](super::requests::Requests), since they are looked up by their own ids. Each
//! forgets everything it holds for a session at once, as when the session is deleted, except
//! `Transcripts`: its `forget` drops the transcript, its load and what waited for it, but keeps
//! the `read_session` calls waiting for a load of that session, which are refused when their
//! load arrives.

use std::collections::VecDeque;
use std::sync::Arc;

use super::scheduler::Generated;
use super::tools::DELETED_SESSION;
use super::transcripts::AfterLoad;
use super::{App, AppError};
use crate::backend::TurnOrigin;
use crate::ids::SessionId;
use crate::store::StoreError;

/// What `App` keeps in memory about one session.
#[derive(Default)]
pub(super) struct LiveSession {
    /// Who started the running turn; taken when the turn ends.
    pub(super) turn_origin: Option<TurnOrigin>,
    /// Prompts Partitur generated for the session while it was running or waiting, oldest
    /// first; one goes out each time its turn ends. Kept in memory only: a restart drops them.
    pub(super) deferred: VecDeque<Generated>,
    /// Whether the session's latest turn was stopped or ended as cancelled, until a turn ends
    /// otherwise. A stopped session stays quiet
    /// until the user prompts it, so settling requests that outlasted that turn, or came
    /// after it, sends no deferred prompt.
    pub(super) stopped: bool,
    /// The line naming the settings that applied when a turn of the session ended; taken by
    /// the next child result or `child waits` of the session that goes out to its
    /// orchestrator. Kept in memory only.
    pub(super) applied_settings: Option<String>,
}

impl App {
    /// What this process keeps about `session`, when it keeps anything.
    pub(super) fn live(&self, session: &SessionId) -> Option<&LiveSession> {
        self.live.get(session)
    }

    /// What this process keeps about `session`, to change, when it keeps anything.
    pub(super) fn live_mut(&mut self, session: &SessionId) -> Option<&mut LiveSession> {
        self.live.get_mut(session)
    }

    /// What this process keeps about `session`, made empty when it keeps nothing yet.
    pub(super) fn live_entry(&mut self, session: &SessionId) -> &mut LiveSession {
        self.live.entry(session.clone()).or_default()
    }

    /// Sends the prompts the user sent to `session` while its transcript loaded or its
    /// context was read, once it is attached and no model change waits for the agent's answer.
    ///
    /// # Errors
    ///
    /// As [`send_queued`](Self::send_queued).
    pub(super) fn send_after_load(&mut self, session: &SessionId) -> Result<(), AppError> {
        if self.attached(session) && !self.effort_pending(session) {
            return self.send_queued(session);
        }
        Ok(())
    }

    /// Whether `session`'s backend session is attached, without checking it exists.
    pub(super) fn attached(&self, session: &SessionId) -> bool {
        self.agents.is_attached(session)
    }

    /// Whether prompts wait for `session` to be attached.
    pub(super) fn has_queued(&self, session: &SessionId) -> bool {
        self.agents.has_queued(session)
    }

    /// Whether a model change of `session` waits for the agent's answer.
    pub(super) fn effort_pending(&self, session: &SessionId) -> bool {
        self.agents.effort_pending(session)
    }

    /// The prompts Partitur deferred for `session`, oldest first; `None` when there are none.
    pub(super) fn deferred_of(&self, session: &SessionId) -> Option<&VecDeque<Generated>> {
        self.live(session)
            .map(|live| &live.deferred)
            .filter(|queue| !queue.is_empty())
    }

    /// Drops the live entry of `session` (who started its turn, the prompts Partitur deferred
    /// for it, whether its latest turn was stopped and the line of applied settings), the link
    /// to its agent (its options, whether it is attached, the prompts waiting for it, a
    /// pending model change, its unanswered option changes and its background tasks), its
    /// transcript with its load and what waited for it, its context and the read of it on its
    /// way, its undecided proposals of children and of settings, its permission requests with
    /// the status it returns to once they are answered, and its unanswered backend requests.
    ///
    /// The tool calls that waited for its transcript are answered that the session was deleted.
    pub(super) fn forget_live(&mut self, session: &SessionId) {
        self.live.remove(session);
        self.agents.forget(session);
        for then in self.transcripts.forget(session) {
            if let AfterLoad::Tool(call) = then {
                call.reply.send(Err(DELETED_SESSION.to_owned()));
            }
        }
        self.contexts.forget(session);
        self.undecided.forget(session);
        self.permissions.forget(session);
        self.requests.forget(session);
    }
}

/// `error` as the app's own: an event the UI cloned shares its error, whose text is what the
/// user sees.
pub(super) fn owned(error: Arc<StoreError>) -> StoreError {
    Arc::try_unwrap(error).unwrap_or_else(|shared| StoreError::Unavailable(shared.to_string()))
}
