//! The context of each session, the files its first prompt and its Env tab draw on, and the
//! read of it on its way.
//!
//! [`Contexts::read`] draws the id of a read from [`Ids`] under [`FilesOwner::Context`] and
//! returns it with the read's queries as a [`FilesAsk`]; a read of the same session on its way
//! is superseded then, so only the latest read of a session waits. [`Contexts::answered`] finds
//! the session again by that id and keeps the context the answers make, replacing the one that
//! arrived before; an answer to a superseded read, to a read of a session forgotten since, or
//! to no read at all is handed back untouched. A session this component holds nothing for has
//! no context and no read on its way. Kept in memory only.

use std::collections::HashMap;
use std::path::PathBuf;

use super::files_ask::FilesAsk;
use super::ids::{FilesOwner, Ids};
use super::lookups::FilesAnswers;
use crate::context::{SessionContext, Wanted, context_from, context_queries};
use crate::files::FilesRequestId;
use crate::ids::SessionId;

/// A read of a session's context on its way.
#[derive(Debug)]
struct ContextRead {
    /// The request; only its answer is taken.
    request: FilesRequestId,
    /// The files it reads, each with what it is read for, in query order.
    reads: Vec<(PathBuf, Wanted)>,
}

/// The context of each session that arrived, and the latest read of it on its way.
#[derive(Debug, Default)]
pub(super) struct Contexts {
    /// The latest context that arrived, by session.
    arrived: HashMap<SessionId, SessionContext>,
    /// The latest read on its way, by session.
    reading: HashMap<SessionId, ContextRead>,
}

impl Contexts {
    /// Starts a read of `session`'s context, superseding a read on its way, and returns the
    /// request that asks the files port for `reads`, under an id drawn for
    /// [`FilesOwner::Context`].
    pub(super) fn read(
        &mut self,
        session: &SessionId,
        reads: Vec<(PathBuf, Wanted)>,
        ids: &mut Ids,
    ) -> FilesAsk {
        let request = ids.files(FilesOwner::Context);
        let queries = context_queries(&reads);
        self.reading
            .insert(session.clone(), ContextRead { request, reads });
        FilesAsk { request, queries }
    }

    /// Whether a read of `session`'s context is on its way.
    pub(super) fn reading(&self, session: &SessionId) -> bool {
        self.reading.contains_key(session)
    }

    /// Keeps the context the `answers` make when `request` is the latest read of a session's
    /// context, ends that read and returns the session; any other answer is handed back.
    ///
    /// # Errors
    ///
    /// Returns the `answers` untouched when no read of any session waits for `request`.
    pub(super) fn answered(
        &mut self,
        request: FilesRequestId,
        answers: FilesAnswers,
    ) -> Result<SessionId, FilesAnswers> {
        let Some(session) = self
            .reading
            .iter()
            .find(|(_, read)| read.request == request)
            .map(|(session, _)| session.clone())
        else {
            return Err(answers);
        };
        let Some(read) = self.reading.remove(&session) else {
            return Err(answers);
        };
        self.arrived
            .insert(session.clone(), context_from(read.reads, answers));
        Ok(session)
    }

    /// Whether `session`'s context is still awaited: none has arrived, or a read is on its way.
    pub(super) fn awaited(&self, session: &SessionId) -> bool {
        !self.arrived.contains_key(session) || self.reading(session)
    }

    /// The latest context of `session` that arrived, `None` before the first.
    pub(super) fn of(&self, session: &SessionId) -> Option<&SessionContext> {
        self.arrived.get(session)
    }

    /// Drops the context of `session` and its read on its way, whose answer is handed back
    /// when it arrives.
    pub(super) fn forget(&mut self, session: &SessionId) {
        self.arrived.remove(session);
        self.reading.remove(session);
    }

    /// Whether anything here still mentions `session`.
    #[cfg(test)]
    pub(super) fn holds(&self, session: &SessionId) -> bool {
        self.arrived.contains_key(session) || self.reading(session)
    }
}

#[cfg(test)]
mod tests;
