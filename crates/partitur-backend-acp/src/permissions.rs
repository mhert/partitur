//! Bookkeeping for a session's open permission requests.
//!
//! The agent asks for permission inside the connection's dispatch loop, which must not wait
//! for the user. The request's responder is parked here under a fresh [`PermissionId`] and
//! answered later, when the user's decision arrives as a command. Nothing here performs I/O
//! beyond handing the decision to the parked responder.
//!
//! Ids come from one [`PermissionIds`] counter that every connection of a backend shares, so
//! an id is never reused while the backend runs, even when a session reconnects.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use partitur_core::{PermissionAnswer, PermissionId};
use thiserror::Error;

/// Sends the answer to one permission request back to the agent.
pub(crate) trait Answer {
    /// Sends `answer`, with the text of a rejection where the protocol has a place for it.
    fn answer(self, answer: PermissionAnswer) -> Result<(), agent_client_protocol::Error>;
}

/// Why a permission answer could not be delivered.
#[derive(Debug, Error)]
pub(crate) enum RespondError {
    /// No request with this id is open: it was never asked, or was already answered.
    #[error("no open permission request {0}")]
    UnknownPermission(PermissionId),
    /// The agent connection refused the answer.
    #[error("failed to answer permission request: {0}")]
    Answer(#[source] agent_client_protocol::Error),
}

/// The source of permission ids, shared by every connection of one backend.
pub(crate) type PermissionIds = Arc<AtomicU64>;

/// The permission requests of one session's connection that wait for the user, by id.
#[derive(Debug)]
pub(crate) struct PendingPermissions<R> {
    ids: PermissionIds,
    open: HashMap<PermissionId, R>,
}

impl<R: Answer> PendingPermissions<R> {
    /// Creates an empty set that takes its ids from `ids`.
    pub(crate) fn new(ids: PermissionIds) -> Self {
        Self {
            ids,
            open: HashMap::new(),
        }
    }

    /// Parks `responder` and returns the id that answers it. Ids are never reused by any
    /// connection sharing the same [`PermissionIds`].
    pub(crate) fn open(&mut self, responder: R) -> PermissionId {
        let id = PermissionId(self.ids.fetch_add(1, Ordering::Relaxed));
        self.open.insert(id, responder);
        id
    }

    /// Answers the request `id` with `answer`.
    ///
    /// # Errors
    ///
    /// Returns [`RespondError::UnknownPermission`] when no request `id` is open, and
    /// [`RespondError::Answer`] when the connection refuses the answer.
    pub(crate) fn respond(
        &mut self,
        id: PermissionId,
        answer: PermissionAnswer,
    ) -> Result<(), RespondError> {
        let responder = self
            .open
            .remove(&id)
            .ok_or(RespondError::UnknownPermission(id))?;
        responder.answer(answer).map_err(RespondError::Answer)
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use std::collections::HashSet;
    use std::sync::{Arc, Mutex};

    use partitur_core::PermissionOptionId;

    use super::*;

    /// Records the answer it was given, or fails like a closed connection.
    struct Recorder {
        answers: Arc<Mutex<Vec<PermissionAnswer>>>,
        fail: bool,
    }

    impl Answer for Recorder {
        fn answer(self, answer: PermissionAnswer) -> Result<(), agent_client_protocol::Error> {
            if self.fail {
                return Err(agent_client_protocol::Error::internal_error());
            }
            self.answers.lock().unwrap().push(answer);
            Ok(())
        }
    }

    fn recorder(answers: &Arc<Mutex<Vec<PermissionAnswer>>>) -> Recorder {
        Recorder {
            answers: Arc::clone(answers),
            fail: false,
        }
    }

    fn pending() -> PendingPermissions<Recorder> {
        PendingPermissions::new(PermissionIds::default())
    }

    #[test]
    fn a_permission_id_is_unique_across_connections() {
        let answers = Arc::default();
        let ids = PermissionIds::default();
        let mut pending = PendingPermissions::new(Arc::clone(&ids));
        let mut reconnected = PendingPermissions::new(ids);
        let first = pending.open(recorder(&answers));
        let second = reconnected.open(recorder(&answers));
        pending.respond(first, PermissionAnswer::Cancelled).unwrap();
        let third = pending.open(recorder(&answers));
        let fourth = reconnected.open(recorder(&answers));
        let ids: HashSet<_> = [first, second, third, fourth].into_iter().collect();
        assert_eq!(
            ids.len(),
            4,
            "ids {first}, {second}, {third}, {fourth} repeat"
        );
    }

    #[test]
    fn responding_to_an_unknown_permission_is_an_error_not_a_panic() {
        let answers = Arc::default();
        let mut pending = pending();
        let error = pending
            .respond(PermissionId(42), PermissionAnswer::Cancelled)
            .unwrap_err();
        assert!(matches!(
            error,
            RespondError::UnknownPermission(PermissionId(42))
        ));
        assert_eq!(error.to_string(), "no open permission request 42");

        let id = pending.open(recorder(&answers));
        pending.respond(id, PermissionAnswer::Cancelled).unwrap();
        let late = pending
            .respond(id, PermissionAnswer::Cancelled)
            .unwrap_err();
        assert!(matches!(late, RespondError::UnknownPermission(late) if late == id));
    }

    #[test]
    fn the_answer_reaches_the_parked_responder() {
        let answers = Arc::default();
        let mut pending = pending();
        let allowed = pending.open(recorder(&answers));
        let cancelled = pending.open(recorder(&answers));
        pending
            .respond(
                allowed,
                PermissionAnswer::Chosen(PermissionOptionId::new("allow-once")),
            )
            .unwrap();
        pending
            .respond(cancelled, PermissionAnswer::Cancelled)
            .unwrap();
        assert_eq!(
            *answers.lock().unwrap(),
            [
                PermissionAnswer::Chosen(PermissionOptionId::new("allow-once")),
                PermissionAnswer::Cancelled
            ]
        );
    }

    #[test]
    fn a_refused_answer_is_reported_and_settles_the_request() {
        let answers = Arc::default();
        let mut pending = pending();
        let id = pending.open(Recorder {
            answers: Arc::clone(&answers),
            fail: true,
        });
        let error = pending
            .respond(id, PermissionAnswer::Cancelled)
            .unwrap_err();
        assert!(matches!(error, RespondError::Answer(_)));
        assert!(
            error
                .to_string()
                .starts_with("failed to answer permission request: ")
        );
        assert!(matches!(
            pending.respond(id, PermissionAnswer::Cancelled),
            Err(RespondError::UnknownPermission(_))
        ));
    }
}
