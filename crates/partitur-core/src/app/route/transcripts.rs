//! Loading the transcripts of the sessions and running what waited for them.
//!
//! A session's transcript is loaded in the background, through the store's queue, the first
//! time something needs it: [`App::with_transcript`] runs what needs it at once when it is
//! loaded, and otherwise queues the load, unless one is on its way, and keeps what needs it
//! waiting, in order. While the load is on its way, every record the session gets is queued
//! for the store as always and kept aside: the load sees only the writes queued before it, so
//! the records kept aside are applied after the loaded ones, and each record shows once. When
//! the load arrives, the transcript is built, what the load itself settles is written, the
//! prompts the user sent meanwhile go out once the session is attached, and then what waited
//! runs in the order it came. A load for a session deleted meanwhile, or one a newer load
//! replaced, is dropped; the tool calls that waited for a deleted session's load are answered
//! that the session was deleted. A load that fails marks the transcript failed, so the view
//! says so until something needs the transcript again and a new load is queued; it answers
//! the tool calls that waited with the failure and drops what else waited, as a failed load
//! always did. A child's report that waited for its transcript reads it as it stood when the
//! turn ended, without a prompt that went out after it. Last, what the session showed while the
//! user was elsewhere is shown, when it is the selected one.
//!
//! [`Transcripts`](crate::app::transcripts::Transcripts) keeps the transcripts, the loads, what
//! waits for them and the `read_session` calls waiting for a load of their own, and finds what
//! a load's id belongs to; `apply_store_event` in `app.rs` then tells the answers apart: it
//! hands a read's answer to `App::answer_read` in `route/peers.rs`, drops a stale one, and gives
//! a transcript's load to this module, which queues the loads, builds the transcript and runs
//! what waited for it.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::app::transcripts::{AfterLoad, Arrived, Joined, LoadAsk, as_seen, joined, tool_calls};
use crate::app::{App, AppError, owned};
use crate::ids::SessionId;
use crate::record::TranscriptRecord;
use crate::store::{StoreCommand, StoreError};
use crate::transcript::Transcript;

impl App {
    /// The loaded transcript of `session`, `None` while it is not loaded.
    pub(in crate::app) fn transcript(&self, session: &SessionId) -> Option<&Transcript> {
        self.transcripts.get(session)
    }

    /// Whether the load of `session`'s transcript is on its way.
    pub(in crate::app) fn loading(&self, session: &SessionId) -> bool {
        self.transcripts.loading(session)
    }

    /// Whether the latest load of `session`'s transcript failed.
    pub(in crate::app) fn load_failed_for(&self, session: &SessionId) -> bool {
        self.transcripts.failed(session)
    }

    /// Runs `then` now when the transcript of `session` is loaded. Otherwise it waits for the
    /// transcript, behind what waits already, and the load is queued unless it is on its way.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists, and what `then`
    /// returns when it runs now.
    pub(in crate::app) fn with_transcript(
        &mut self,
        session: &SessionId,
        then: AfterLoad,
    ) -> Result<(), AppError> {
        if self.transcript(session).is_some() {
            return self.run_after_load(session, then);
        }
        self.start_load(session)?;
        self.transcripts.wait(session, then);
        Ok(())
    }

    /// Queues the load of the transcript of `session`, unless it is loaded or on its way.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists.
    pub(in crate::app) fn start_load(&mut self, session: &SessionId) -> Result<(), AppError> {
        let project = self.session(session)?.project.clone();
        if let Some(ask) = self.transcripts.need(session, project, &mut self.ids) {
            self.perform_load(ask);
        }
        Ok(())
    }

    /// Queues `ask` on the store.
    pub(in crate::app) fn perform_load(&mut self, ask: LoadAsk) {
        let LoadAsk {
            request,
            project,
            session,
        } = ask;
        self.queue.send(StoreCommand::Load {
            request,
            project,
            session,
        });
    }

    /// Takes up the answer to the load of the transcript of `session` that `arrived`, as the
    /// module describes.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Store`] when the load failed, and the first error of what waited
    /// for the transcript; what comes after a failure runs all the same.
    pub(in crate::app) fn transcript_loaded(
        &mut self,
        session: &SessionId,
        arrived: Arrived,
        records: Result<Vec<TranscriptRecord>, Arc<StoreError>>,
    ) -> Result<(), AppError> {
        let Arrived { later, waiting } = arrived;
        let built = records
            .map_err(|error| AppError::Store(owned(error)))
            .and_then(|records| {
                let joined = joined(records, later);
                self.load_transcript(session, &joined.records)
                    .map(|()| joined)
            });
        let Joined { records, loaded } = match built {
            Ok(joined) => joined,
            Err(error) => return self.load_failed(session, waiting, error),
        };
        let mut first = self.send_after_load(session).err();
        for then in waiting {
            let ran = match then {
                AfterLoad::Report {
                    outcome,
                    origin,
                    seen,
                } => {
                    let at_end = as_seen(&records, loaded, seen);
                    self.report_loaded(session, outcome, origin, at_end.as_ref())
                }
                other => self.run_after_load(session, other),
            };
            if let Err(error) = ran {
                first.get_or_insert(error);
            }
        }
        self.show_what_waits();
        first.map_or(Ok(()), Err)
    }

    /// Settles a load of the transcript of `session` that failed with `error`: the session
    /// shows that its history could not be read until something needs the transcript again,
    /// and that queues a new load. The tool calls in `waiting` are answered with the failure,
    /// the rest of it is dropped and the prompts sent meanwhile go out, as they are stored
    /// and a later load shows them.
    ///
    /// # Errors
    ///
    /// Returns `error`, or before it what sending the prompts returned.
    fn load_failed(
        &mut self,
        session: &SessionId,
        waiting: VecDeque<AfterLoad>,
        error: AppError,
    ) -> Result<(), AppError> {
        self.transcripts.failed_load(session);
        for call in tool_calls(waiting) {
            call.reply.send(Err(error.to_string()));
        }
        self.send_after_load(session).and(Err(error))
    }

    /// Runs `then`, which waited for the transcript of `session`.
    ///
    /// # Errors
    ///
    /// What the delivery, the report or the tool call returns.
    fn run_after_load(&mut self, session: &SessionId, then: AfterLoad) -> Result<(), AppError> {
        match then {
            AfterLoad::Deliver(generated) => self.deliver(session, generated).map(drop),
            AfterLoad::Report {
                outcome, origin, ..
            } => self.report_loaded(session, outcome, origin, None),
            AfterLoad::Tool(call) => self.tool_call_received(call),
        }
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod unread_tests;
