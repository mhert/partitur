//! Questions the user interface asks of the files port.
//!
//! What a view shows can depend on the disk: whether a path an answer names exists, or the
//! text of a document a session reports. The view never looks itself. It asks through
//! [`App::ask_files`], which queues the queries like every other request to the port, and
//! takes the answers with [`App::take_files_answers`] once [`App::apply_files_event`] took
//! them in. What an answer means is the view's to say; the app only carries it.

use super::App;
use super::ids::FilesOwner;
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

impl App {
    /// Queues `queries` at the files port for the caller and returns the request, which the
    /// answers are handed out under by [`take_files_answers`](Self::take_files_answers).
    pub fn ask_files(&mut self, queries: Vec<FilesQuery>) -> FilesRequestId {
        let request = self.files_request(FilesOwner::Lookups);
        self.files.query(request, queries);
        self.lookups.asked.push(request);
        request
    }

    /// Hands out the answers to the requests of [`ask_files`](Self::ask_files) that arrived
    /// since the last call, in the order they arrived.
    pub fn take_files_answers(&mut self) -> Vec<(FilesRequestId, FilesAnswers)> {
        std::mem::take(&mut self.lookups.answered)
    }

    /// Keeps the answer to a request of [`ask_files`](Self::ask_files) until it is taken;
    /// `None` then. Answers to any other request are returned back untouched.
    pub(super) fn lookup_answered(
        &mut self,
        request: FilesRequestId,
        answers: FilesAnswers,
    ) -> Option<FilesAnswers> {
        let Some(at) = self
            .lookups
            .asked
            .iter()
            .position(|asked| *asked == request)
        else {
            return Some(answers);
        };
        self.lookups.asked.swap_remove(at);
        self.lookups.answered.push((request, answers));
        None
    }
}

#[cfg(test)]
mod tests;
