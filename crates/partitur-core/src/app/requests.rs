//! The backend requests that have not been answered yet.
//!
//! A create or a load of a backend session goes out under a request id and is answered by an
//! event that carries the same id. [`Requests`] keeps, for each id, the session it was made for
//! and what it asked for, until the answer takes it off. An answer for an id that is not kept,
//! because it was answered before or forgotten with its session, finds nothing.
//!
//! Which of the two a session's backend session is opened with is [`opening`].

use std::collections::HashMap;

use crate::ids::{BackendSessionId, RequestId, SessionId};
use crate::session::Session;

/// What an unanswered backend request asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Request {
    /// [`Backend::new_session`](crate::backend::Backend::new_session).
    Create,
    /// [`Backend::load_session`](crate::backend::Backend::load_session).
    Load,
}

/// How a session's backend session is opened ([`opening`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Opening<'a> {
    /// The stored backend session is loaded.
    Load(&'a BackendSessionId),
    /// A backend session is created.
    Create,
}

impl Opening<'_> {
    /// What the request that opens the backend session asks for.
    pub(super) fn request(self) -> Request {
        match self {
            Self::Load(_) => Request::Load,
            Self::Create => Request::Create,
        }
    }
}

/// How `session`'s backend session is opened: its record's backend session is loaded when it
/// holds one, else one is created.
pub(super) fn opening(session: &Session) -> Opening<'_> {
    match &session.backend_session {
        Some(backend_session) => Opening::Load(backend_session),
        None => Opening::Create,
    }
}

/// The backend requests that have not been answered yet.
#[derive(Debug, Default)]
pub(super) struct Requests {
    /// Each request's session and what it asked for.
    pending: HashMap<RequestId, (SessionId, Request)>,
}

impl Requests {
    /// Whether a request made for `session` is unanswered.
    pub(super) fn any_for(&self, session: &SessionId) -> bool {
        self.pending.values().any(|(made, _)| made == session)
    }

    /// Keeps `request`, made for `session` and asking for `kind`, until it is answered. Called
    /// once the backend accepted the call.
    pub(super) fn sent(&mut self, request: RequestId, session: SessionId, kind: Request) {
        self.pending.insert(request, (session, kind));
    }

    /// Takes `request` off the unanswered ones and returns what it asked for, or `None` when
    /// it is not pending.
    pub(super) fn answered(&mut self, request: RequestId) -> Option<Request> {
        self.pending.remove(&request).map(|(_, kind)| kind)
    }

    /// Drops every request made for `session`.
    pub(super) fn forget(&mut self, session: &SessionId) {
        self.pending.retain(|_, (made, _)| made != session);
    }

    /// Whether `request` is unanswered.
    #[cfg(test)]
    pub(super) fn holds(&self, request: RequestId) -> bool {
        self.pending.contains_key(&request)
    }

    /// How many requests are unanswered.
    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.pending.len()
    }

    /// Drops every request.
    #[cfg(test)]
    pub(super) fn clear(&mut self) {
        self.pending.clear();
    }
}

#[cfg(test)]
mod tests;
