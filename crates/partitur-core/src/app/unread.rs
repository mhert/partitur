//! Unread sessions: a session is unread when an agent message arrived for it while it was not
//! the selected session, and stays so until it is selected. Only the agent's answer counts;
//! its thoughts, tool calls, plans and notices, and what Partitur records itself, do not. The
//! selected session never becomes unread, whichever tab is up. Children and orchestrators
//! follow the same rule, and the flag is kept on the stored [`Session`](crate::Session), so
//! it survives a restart.

use crate::ids::SessionId;
use crate::record::TranscriptRecord;

use super::App;

impl App {
    /// Marks `session` unread when `record` is an agent message and the session is not the
    /// selected one; returns whether its flag changed.
    pub(super) fn note_unread(&mut self, session: &SessionId, record: &TranscriptRecord) -> bool {
        if !matches!(record, TranscriptRecord::AgentText(_))
            || self.sessions.current() == Some(session)
        {
            return false;
        }
        self.set_unread(session, true)
    }

    /// Counts `session` read; returns whether its flag changed.
    pub(super) fn note_read(&mut self, session: &SessionId) -> bool {
        self.set_unread(session, false)
    }

    /// Sets the unread flag of `session` to `unread`; returns whether it changed.
    fn set_unread(&mut self, session: &SessionId, unread: bool) -> bool {
        self.sessions
            .update(session, |stored| {
                std::mem::replace(&mut stored.unread, unread) != unread
            })
            .is_some_and(|(_, changed)| changed)
    }
}

#[cfg(test)]
mod tests;
