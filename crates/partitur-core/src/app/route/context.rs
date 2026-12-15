//! Reading a session's context, the files its first prompt and its Env tab draw on, in the
//! background.
//!
//! The context of a session is read through the files port, in one request of
//! [`FilesQuery::Read`](crate::files::FilesQuery::Read)s, when its backend session attaches
//! unless a read is on its way already, each time the Env tab is shown for it, and whenever a
//! prompt that carries the instructions is sent, so that prompt takes the files as they are
//! then. Only the latest read's answer is taken; one for a session deleted meanwhile is
//! dropped. The contexts and the reads on their way are kept in
//! [`Contexts`](crate::app::contexts::Contexts).
//!
//! A prompt that carries the instructions, the first a backend session gets, waits among the
//! session's queued prompts until the context is read, as it waits while the transcript
//! loads; when the read arrives, the waiting prompts go out once the session is attached and
//! no model change waits for the agent. Until a session's context first arrives, its Env tab
//! lists no instruction files.

use crate::app::{App, AppError, FilesAnswers};
use crate::context::{SessionContext, context_reads};
use crate::files::FilesRequestId;
use crate::ids::SessionId;

impl App {
    /// Asks the files port for the context of `session`, as the [module](self) describes; a
    /// read on its way already is superseded.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists and
    /// [`AppError::UnknownProject`] when its project is gone.
    pub(in crate::app) fn read_context(&mut self, session: &SessionId) -> Result<(), AppError> {
        let found = self.session(session)?;
        let reads = context_reads(self.project(&found.project)?, found);
        let ask = self.contexts.read(session, reads, &mut self.ids);
        self.perform_files([ask]);
        Ok(())
    }

    /// Reads the context of `session` unless a read is on its way already.
    ///
    /// # Errors
    ///
    /// As [`read_context`](Self::read_context).
    pub(in crate::app) fn ensure_context_read(
        &mut self,
        session: &SessionId,
    ) -> Result<(), AppError> {
        if self.contexts.reading(session) {
            return Ok(());
        }
        self.read_context(session)
    }

    /// Takes the `answers` to `request` when it is the latest read of a session's context:
    /// the context is kept, the prompts that waited for it are sent and the session saved,
    /// and `None` is returned. Any other answer, one to a superseded read or to a read for a
    /// session gone since, is handed back untouched, and the router drops it.
    ///
    /// # Errors
    ///
    /// As [`send_after_load`](Self::send_after_load).
    pub(in crate::app) fn context_answered(
        &mut self,
        request: FilesRequestId,
        answers: FilesAnswers,
    ) -> Result<Option<FilesAnswers>, AppError> {
        let session = match self.contexts.answered(request, answers) {
            Ok(session) => session,
            Err(answers) => return Ok(Some(answers)),
        };
        let waiting = self.has_queued(&session);
        self.send_after_load(&session)?;
        if waiting {
            // A prompt that went out has the instructions marked as sent.
            self.change_session(session, |_| {})?;
        }
        Ok(None)
    }

    /// Whether a prompt to `session` has to wait for its context: it carries the
    /// instructions, and the context has not arrived or a read is on its way.
    pub(in crate::app) fn awaits_context(&self, session: &SessionId) -> bool {
        let injected = self
            .session(session)
            .is_ok_and(|found| found.instructions_injected);
        !injected && self.contexts.awaited(session)
    }

    /// The latest context of `session` that arrived, `None` before the first.
    pub(in crate::app) fn context_of(&self, session: &SessionId) -> Option<&SessionContext> {
        self.contexts.of(session)
    }
}

#[cfg(test)]
mod tests;
