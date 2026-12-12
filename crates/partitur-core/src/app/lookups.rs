//! Questions the user interface asks of the files port.
//!
//! What a view shows can depend on the disk: whether a path an answer names exists, or the
//! text of a document a session reports. The view never looks itself. It asks the app, which
//! queues the queries like every other request to the port, and takes the answers from the
//! app once the router took them in. What an answer means is the view's to say; the app only
//! carries it.
//!
//! The lookups draw the id of each question from [`Ids`] and return it with its queries as a
//! [`FilesAsk`], which the router sends to the port. They keep an answer when its question
//! still waits and drop it otherwise, and hand out the kept answers in the order they arrived.

use super::files_ask::FilesAsk;
use super::ids::{FilesOwner, Ids};
use crate::files::{FilesAnswer, FilesError, FilesQuery, FilesRequestId};

/// The answers to one request: one per query, in order.
pub type FilesAnswers = Vec<Result<FilesAnswer, FilesError>>;

/// The questions asked for the user interface and the answers it has not taken yet.
#[derive(Debug, Default)]
pub(super) struct Lookups {
    /// The requests on their way.
    asked: Vec<FilesRequestId>,
    /// The answers that arrived, in that order.
    answered: Vec<(FilesRequestId, FilesAnswers)>,
}

impl Lookups {
    /// Asks `queries` under the next files id, drawn for the lookups, and returns the request
    /// to send to the port. Its answers wait for [`take`](Self::take) under that id.
    pub(super) fn ask(&mut self, queries: Vec<FilesQuery>, ids: &mut Ids) -> FilesAsk {
        let request = ids.files(FilesOwner::Lookups);
        self.asked.push(request);
        FilesAsk { request, queries }
    }

    /// Hands out the answers that arrived since the last call, in the order they arrived.
    pub(super) fn take(&mut self) -> Vec<(FilesRequestId, FilesAnswers)> {
        std::mem::take(&mut self.answered)
    }

    /// Keeps the `answers` to `request` until they are taken when the request waits for
    /// them; drops them otherwise.
    pub(super) fn answered(&mut self, request: FilesRequestId, answers: FilesAnswers) {
        let Some(at) = self.asked.iter().position(|asked| *asked == request) else {
            return;
        };
        self.asked.swap_remove(at);
        self.answered.push((request, answers));
    }
}

#[cfg(test)]
mod tests;
