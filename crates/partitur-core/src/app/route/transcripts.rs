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
//! turn ended, without a prompt that went out after it.
//!
//! [`Transcripts`](crate::app::transcripts::Transcripts) keeps the transcripts, the loads and
//! what waits for them; this module queues the loads and runs what waited.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::app::live::owned;
use crate::app::transcripts::{AfterLoad, Arrived, LoadAsk, as_seen};
use crate::app::{App, AppError};
use crate::ids::{ProjectId, SessionId};
use crate::record::TranscriptRecord;
use crate::store::{LoadId, StoreCommand, StoreError};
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

    /// Queues the load of the records of `session`, a session of `project`, and returns its id.
    pub(in crate::app) fn queue_load(&mut self, project: ProjectId, session: SessionId) -> LoadId {
        let request = self.ids.load();
        self.perform_load(LoadAsk {
            request,
            project,
            session,
        });
        request
    }

    /// Queues `ask` on the store.
    fn perform_load(&mut self, ask: LoadAsk) {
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

    /// Takes up the answer to the load `request` of the transcript of `session`, as the module
    /// describes.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Store`] when the load failed, and the first error of what waited
    /// for the transcript; what comes after a failure runs all the same.
    pub(in crate::app) fn transcript_loaded(
        &mut self,
        request: LoadId,
        session: &SessionId,
        records: Result<Vec<TranscriptRecord>, Arc<StoreError>>,
    ) -> Result<(), AppError> {
        let Some(Arrived { later, waiting }) = self.transcripts.arrived(request, session) else {
            return Ok(());
        };
        let loaded = records.as_ref().map_or(0, Vec::len);
        let built = records
            .map_err(|error| AppError::Store(owned(error)))
            .and_then(|mut records| {
                records.extend(later);
                self.load_transcript(session, &records).map(|()| records)
            });
        let records = match built {
            Ok(records) => records,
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
        first.map_or(Ok(()), Err)
    }

    /// Settles a load of the transcript of `session` that failed with `error`: the session
    /// shows that its history could not be read until it is selected again, the tool calls
    /// in `waiting` are answered with the failure, the rest of it is dropped and the prompts
    /// sent meanwhile go out, as they are stored and a later load shows them.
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
        for then in waiting {
            if let AfterLoad::Tool(call) = then {
                call.reply.send(Err(error.to_string()));
            }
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
