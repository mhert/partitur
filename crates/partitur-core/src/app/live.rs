//! What `App` keeps in memory about each session it has dealt with in this process, in one
//! place. A [`LiveSession`] holds the options its backend offers, whether it is attached, the
//! prompts waiting for it, who started its turn, its background tasks, the prompts Partitur
//! deferred for it, whether the model change sent when it attached waits for the agent's
//! answer, its unanswered option changes, its undecided proposals of children and of settings,
//! the files its first prompt and its Env tab draw on and the read of them on its way, whether
//! its latest turn was stopped and the settings that applied when a turn ended. A session
//! without an entry has none of these: each field's empty value means the same as no entry.
//!
//! The session's transcript, as far as it is loaded, and its load are kept apart, in
//! [`Transcripts`](super::transcripts::Transcripts). So are the permission requests waiting
//! for an answer, with the status a session returns to once they are answered, and the
//! unanswered backend requests, in [`Permissions`](super::permissions::Permissions) and
//! [`Requests`](super::requests::Requests), since they are looked up by their own ids. Each
//! forgets everything it holds for a session at once, as when the session is deleted, except
//! `Transcripts`: its `forget` drops the transcript, its load and what waited for it, but keeps
//! the `read_session` calls waiting for a load of that session, which are refused when their
//! load arrives.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use super::context::ContextRead;
use super::scheduler::Generated;
use super::tools::DELETED_SESSION;
use super::transcripts::AfterLoad;
use super::{App, AppError, QueuedPrompt};
use crate::backend::{ConfigOption, ProposedChild, TurnOrigin};
use crate::child_settings::ProposedSettings;
use crate::context::SessionContext;
use crate::ids::{ConfigId, ConfigValueId, ProposalId, SessionId};
use crate::store::StoreError;
use crate::view_model::BackgroundTasks;

/// What `App` keeps in memory about one session.
#[derive(Default)]
pub(super) struct LiveSession {
    /// The options the session's backend offers.
    pub(super) config: Vec<ConfigOption>,
    /// Whether the session's backend session was created or loaded by this process, so
    /// prompts can go to it directly. A backend id restored from the store is not attached.
    pub(super) attached: bool,
    /// Prompts waiting for the session to be attached, oldest first.
    pub(super) queued: Vec<QueuedPrompt>,
    /// Who started the running turn; taken when the turn ends.
    pub(super) turn_origin: Option<TurnOrigin>,
    /// How many background tasks the session's agent runs. Kept in memory only: the
    /// background tasks end with the agent's process.
    pub(super) background: usize,
    /// Prompts Partitur generated for the session while it was running or waiting, oldest
    /// first; one goes out each time its turn ends. Kept in memory only: a restart drops them.
    pub(super) deferred: VecDeque<Generated>,
    /// Whether the model change sent when the session attached waits for the agent's answer:
    /// until the options for the new model arrive, or the agent rejects the change, the
    /// recorded effort is kept as it is and the prompts waiting for the session stay queued.
    pub(super) effort_pending: bool,
    /// For each option Partitur changed and the agent has not answered yet, the value the
    /// agent reported last: a change the agent rejects puts it back.
    pub(super) unconfirmed: HashMap<ConfigId, ConfigValueId>,
    /// The proposals the user has not decided yet, with their children: the ones made in this
    /// process and the undecided ones of the transcript loaded from the store.
    pub(super) proposals: HashMap<ProposalId, Vec<ProposedChild>>,
    /// The settings proposals the user has not decided yet, with their settings: the ones made
    /// in this process and the undecided ones of the transcript loaded from the store.
    pub(super) configurations: HashMap<ProposalId, Vec<ProposedSettings>>,
    /// The files the session's first prompt and its Env tab draw on, as the latest read that
    /// arrived found them.
    pub(super) context: Option<SessionContext>,
    /// The read of the context on its way; only its answer is taken.
    pub(super) context_read: Option<ContextRead>,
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

impl BackgroundTasks for HashMap<SessionId, LiveSession> {
    fn background(&self, session: &SessionId) -> usize {
        self.get(session).map_or(0, |live| live.background)
    }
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
        self.live(session).is_some_and(|live| live.attached)
    }

    /// Whether prompts wait for `session` to be attached.
    pub(super) fn has_queued(&self, session: &SessionId) -> bool {
        self.live(session)
            .is_some_and(|live| !live.queued.is_empty())
    }

    /// Whether a model change of `session` waits for the agent's answer.
    pub(super) fn effort_pending(&self, session: &SessionId) -> bool {
        self.live(session).is_some_and(|live| live.effort_pending)
    }

    /// The prompts Partitur deferred for `session`, oldest first; `None` when there are none.
    pub(super) fn deferred_of(&self, session: &SessionId) -> Option<&VecDeque<Generated>> {
        self.live(session)
            .map(|live| &live.deferred)
            .filter(|queue| !queue.is_empty())
    }

    /// Drops everything this process keeps about `session`, its transcript, its waiting
    /// permission requests with the status it returns to once they are answered, and its
    /// unanswered backend requests among them.
    ///
    /// The tool calls that waited for its transcript are answered that the session was deleted.
    pub(super) fn forget_live(&mut self, session: &SessionId) {
        self.live.remove(session);
        for then in self.transcripts.forget(session) {
            if let AfterLoad::Tool(call) = then {
                call.reply.send(Err(DELETED_SESSION.to_owned()));
            }
        }
        self.permissions.forget(session);
        self.requests.forget(session);
    }
}

/// `error` as the app's own: an event the UI cloned shares its error, whose text is what the
/// user sees.
pub(super) fn owned(error: Arc<StoreError>) -> StoreError {
    Arc::try_unwrap(error).unwrap_or_else(|shared| StoreError::Unavailable(shared.to_string()))
}
