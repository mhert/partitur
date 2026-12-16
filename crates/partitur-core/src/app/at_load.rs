//! What a stored session becomes when the app loads it: [`start`] answers its status at start
//! and whether it needs the default backend or the notice of an interrupted turn, as one
//! [`AtLoad`]. A session that was interrupted before stays so; one [left in a turn](left_in_turn)
//! becomes interrupted, with the notice [`INTERRUPTED`] to record; one that
//! [waits](waits_at_load) for the user at an open gate, with a question open or with an open
//! review starts waiting; every other session starts idle. A session without a backend takes
//! the default one.
//!
//! The answer is applied to the stored record by [`AtLoad::apply`], before the session enters
//! `Sessions`: a function of one record changes that record and nothing else.
//!
//! Only a waiting session without marks has its stored records read, through the lazy `records`
//! that `App::load` hands in; the read, the record of the notice and their errors stay there.

use crate::ids::BackendId;
use crate::record::TranscriptRecord;
use crate::session::{Session, Status};
use crate::transcript::Transcript;

#[cfg(test)]
mod tests;

/// The notice a session gets when Partitur closed during its turn, so the turn never ended.
pub(super) const INTERRUPTED: &str = "Partitur closed before this turn ended";

/// What a stored session starts with: its status, the default backend when it had none and the
/// notice of the turn it was just found interrupted in.
#[derive(Debug, PartialEq)]
pub(super) struct AtLoad {
    /// The status it starts with.
    status: Status,
    /// The backend it takes, `None` when it keeps its own.
    backend: Option<BackendId>,
    /// The notice to record, `None` unless it was left in a turn just now.
    notice: Option<TranscriptRecord>,
}

impl AtLoad {
    /// The notice to record for the turn the session was left in, `None` when there is none.
    pub(super) fn notice(&self) -> Option<&TranscriptRecord> {
        self.notice.as_ref()
    }

    /// Applies this start to `session`: the backend it takes, the notice to its
    /// [history marks](crate::HistoryMarks) when it has any, and its status. Returns whether the
    /// stored record changed in a way to be saved: a backend was filled in or a notice recorded.
    pub(super) fn apply(self, session: &mut Session) -> bool {
        let mut changed = false;
        if let Some(backend) = self.backend {
            session.backend = backend;
            changed = true;
        }
        if let Some(notice) = &self.notice {
            if let Some(marks) = &mut session.history {
                marks.apply(notice);
            }
            changed = true;
        }
        session.status = self.status;
        changed
    }
}

/// What the stored `session` starts with, `default` being the backend a session without one
/// takes. `records` reads its stored records, and is called only for a waiting session without
/// marks, as [`left_in_turn`] tells.
///
/// # Errors
///
/// Returns the error of `records`.
pub(super) fn start<E>(
    session: &Session,
    default: &BackendId,
    records: impl FnOnce() -> Result<Vec<TranscriptRecord>, E>,
) -> Result<AtLoad, E> {
    let backend = session.backend.is_unset().then(|| default.clone());
    let (status, notice) = if session.status == Status::Interrupted {
        (Status::Interrupted, None)
    } else if left_in_turn(session, records)? {
        let notice = TranscriptRecord::Notice(INTERRUPTED.into());
        (Status::Interrupted, Some(notice))
    } else if waits_at_load(session) {
        (Status::WaitingForYou, None)
    } else {
        (Status::Idle, None)
    };
    Ok(AtLoad {
        status,
        backend,
        notice,
    })
}

/// Whether `session`, not left in a turn, waits for you at load: at an open gate, with a
/// question open or with an open review.
fn waits_at_load(session: &Session) -> bool {
    session
        .workflow
        .as_ref()
        .is_some_and(|view| view.gate.is_some())
        || session.question.is_some()
        || session
            .review_state
            .as_ref()
            .is_some_and(|state| state.open.is_some())
}

/// Whether the stored `session` was in a turn when Partitur closed, by the rule `App::in_turn`
/// applies to a live one: a running session is, and a waiting one only while a permission
/// request of its turn is unanswered, which its
/// [history marks](crate::HistoryMarks::has_open_permission) tell. A session that waits only for
/// a decision on a proposal had its turn end already. Only a waiting session whose marks the
/// store could not fill in has its history read, by calling `records`, as a start-up may.
///
/// # Errors
///
/// Returns the error of `records`.
pub(super) fn left_in_turn<E>(
    session: &Session,
    records: impl FnOnce() -> Result<Vec<TranscriptRecord>, E>,
) -> Result<bool, E> {
    Ok(match session.status {
        Status::Running => true,
        Status::WaitingForYou => match &session.history {
            Some(marks) => marks.has_open_permission(),
            None => Transcript::from_updates(&records()?)
                .unanswered_permissions()
                .next()
                .is_some(),
        },
        Status::Idle | Status::Interrupted | Status::Done | Status::Failed => false,
    })
}
