//! The state of each session's turn in this process: who started the running turn, whether
//! the latest turn was stopped or ended as cancelled, the prompts Partitur deferred for the
//! session and the line of settings that applied when a turn of it ended.
//!
//! A session gets an entry with the first change that records something for it: a turn
//! [starts](Turns::started), a turn is [stopped](Turns::stopped) or
//! [ends otherwise](Turns::ended_otherwise), a prompt is [deferred](Turns::defer), or a line of
//! settings is [recorded](Turns::settings_applied) or [kept](Turns::keep_applied). Taking the
//! origin, the next deferred prompt or the line, and [dropping](Turns::drop_deferred) deferred
//! prompts change only an entry there is; the entry stays until the session is
//! [forgotten](Turns::forget). A session without an entry reads as the empty value of each:
//! no origin, not stopped, no deferred prompt, no line. Kept in memory only: a restart drops
//! all of it.
//!
//! The origin of a turn that ended with none recorded is the user's
//! ([`Turns::take_ended_origin`]); a wait reported after its turn ended names
//! [`WAIT_OUTCOME`] and [`WAIT_ORIGIN`], and a generated turn counts as started by
//! [`GENERATED_ORIGIN`]. A turn stopped before its prompts went out leaves [`UNSENT_STOP`], a
//! turn that fails without its agent ending it [`failed_turn`], both an [`EndWithoutAgent`], and
//! whether a deferred prompt follows a delivered wake is [`sends_deferred_after_wake`].
//!
//! Where a turn leaves a session is a rule without state: [`started_status`] tells the status
//! of a turn the agent starts, [`ended_as`] what the record its agent ends it with leaves, and
//! [`turn_end`] what the end of a turn leaves, as one [`TurnEnd`].

use std::collections::{HashMap, VecDeque};

use super::AppError;
use super::generated::Generated;
use crate::backend::{ChildOutcome, StopReason, TurnOrigin};
use crate::ids::SessionId;
use crate::record::TranscriptRecord;
use crate::session::Status;

/// How a child's wait reported after its turn ended says the turn ended: normally. The stop
/// reason of the child's last turn is not stored.
pub(super) const WAIT_OUTCOME: ChildOutcome = ChildOutcome::Ended(StopReason::EndTurn);

/// Who a child's wait reported after its turn ended says started the turn: the orchestrator.
/// The origin of the child's last turn is not stored.
pub(super) const WAIT_ORIGIN: TurnOrigin = TurnOrigin::Orchestrator;

/// Who a generated turn counts as started by: the orchestrator. A prompt from an orchestrator
/// is, and the others go to top-level sessions (orchestrators, proposers woken by a decision
/// and new siblings), which have no parent to report the origin to.
pub(super) const GENERATED_ORIGIN: TurnOrigin = TurnOrigin::Orchestrator;

/// What a turn that ends without its agent ending it leaves, stopped before its prompts went
/// out ([`UNSENT_STOP`]) or failed ([`failed_turn`]): the status the session takes, how its turn
/// is reported to its parent and whether the next deferred prompt goes out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EndWithoutAgent {
    /// The status the session takes.
    pub(super) status: Status,
    /// How its turn is reported to its parent.
    pub(super) outcome: ChildOutcome,
    /// Whether the next prompt deferred for the session goes out.
    pub(super) drain: bool,
}

/// A stop before the prompts went out leaves the session [`Idle`](Status::Idle), reports the
/// turn as [`Cancelled`](StopReason::Cancelled) and sends no deferred prompt.
pub(super) const UNSENT_STOP: EndWithoutAgent = EndWithoutAgent {
    status: Status::Idle,
    outcome: ChildOutcome::Ended(StopReason::Cancelled),
    drain: false,
};

/// Why a turn fails without its agent ending it ([`failed_turn`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TurnFailure {
    /// The connection to the agent closed in the turn.
    ConnectionClosed,
    /// The backend session could not be created.
    NotCreated,
}

/// What a turn that fails for `failure` leaves, `notice` being what its parent is told: the
/// session is [`Failed`](Status::Failed) and the turn is reported as failed with `notice`. After
/// a [closed connection](TurnFailure::ConnectionClosed) the next deferred prompt goes out, which
/// loads the backend session again; when the backend session
/// [could not be created](TurnFailure::NotCreated) the deferred prompts stay queued, since they
/// would only fail again.
pub(super) fn failed_turn(failure: TurnFailure, notice: String) -> EndWithoutAgent {
    EndWithoutAgent {
        status: Status::Failed,
        outcome: ChildOutcome::Failed(notice),
        drain: failure == TurnFailure::ConnectionClosed,
    }
}

/// What a turn its agent ends with `record` leaves: a
/// [`TurnEnded`](TranscriptRecord::TurnEnded) record makes the session [`Idle`](Status::Idle)
/// and reports the turn as ended for its reason, a [`Failed`](TranscriptRecord::Failed) record
/// makes it [`Failed`](Status::Failed) and reports the failure with its error. `None` for any
/// other record.
pub(super) fn ended_as(record: &TranscriptRecord) -> Option<(Status, ChildOutcome)> {
    match record {
        TranscriptRecord::TurnEnded(reason) => Some((Status::Idle, ChildOutcome::Ended(*reason))),
        TranscriptRecord::Failed(error) => {
            Some((Status::Failed, ChildOutcome::Failed(error.clone())))
        }
        _ => None,
    }
}

/// Whether the oldest prompt deferred for a session goes out after a wake of it was delivered:
/// only when the wake did not go out now, as `went_out` says, and `in_turn` says the session is
/// not in a turn. `in_turn` is asked only when the wake did not go out.
///
/// # Errors
///
/// Returns what `in_turn` fails with.
pub(super) fn sends_deferred_after_wake(
    went_out: bool,
    in_turn: impl FnOnce() -> Result<bool, AppError>,
) -> Result<bool, AppError> {
    Ok(!went_out && !in_turn()?)
}

/// The state of one session's turn.
#[derive(Debug, Default)]
struct Turn {
    /// Who started the running turn; taken when the turn ends.
    origin: Option<TurnOrigin>,
    /// Whether the session's latest turn was stopped or ended as cancelled, until a turn ends
    /// otherwise.
    stopped: bool,
    /// Prompts Partitur generated for the session that did not go out when they came, oldest
    /// first.
    deferred: VecDeque<Generated>,
    /// The line naming the settings that applied when a turn of the session ended.
    applied: Option<String>,
}

/// The state of each session's turn, by session.
#[derive(Debug, Default)]
pub(super) struct Turns {
    /// The entry of each session something was recorded for.
    by_session: HashMap<SessionId, Turn>,
}

impl Turns {
    /// The entry of `session`, made empty when there is none yet.
    fn entry(&mut self, session: &SessionId) -> &mut Turn {
        self.by_session.entry(session.clone()).or_default()
    }

    /// Records that `origin` started a turn of `session`.
    pub(super) fn started(&mut self, session: &SessionId, origin: TurnOrigin) {
        self.entry(session).origin = Some(origin);
    }

    /// Takes who started `session`'s turn; `None` when nobody was recorded.
    fn take_origin(&mut self, session: &SessionId) -> Option<TurnOrigin> {
        self.by_session
            .get_mut(session)
            .and_then(|turn| turn.origin.take())
    }

    /// Takes who started `session`'s turn that ended, as its parent is told; a turn nobody was
    /// recorded for counts as the [user's](TurnOrigin::User).
    pub(super) fn take_ended_origin(&mut self, session: &SessionId) -> TurnOrigin {
        self.take_origin(session).unwrap_or(TurnOrigin::User)
    }

    /// Records that `session`'s latest turn was stopped or ended as cancelled.
    pub(super) fn stopped(&mut self, session: &SessionId) {
        self.entry(session).stopped = true;
    }

    /// Records that `session`'s latest turn ended neither stopped nor cancelled.
    pub(super) fn ended_otherwise(&mut self, session: &SessionId) {
        self.entry(session).stopped = false;
    }

    /// Defers `generated` for `session`: it takes the place of the first deferred prompt it
    /// [replaces](Generated::replaced_by), or else waits after all the others.
    pub(super) fn defer(&mut self, session: &SessionId, generated: Generated) {
        let queue = &mut self.entry(session).deferred;
        match queue
            .iter_mut()
            .find(|queued| queued.replaced_by(&generated))
        {
            Some(queued) => *queued = generated,
            None => queue.push_back(generated),
        }
    }

    /// Takes the oldest prompt deferred for `session`; `None` when there is none.
    pub(super) fn next(&mut self, session: &SessionId) -> Option<Generated> {
        self.by_session
            .get_mut(session)
            .and_then(|turn| turn.deferred.pop_front())
    }

    /// Drops the prompts deferred for `session` for which `matches` holds and returns how many
    /// it dropped; the others keep their order.
    pub(super) fn drop_deferred(
        &mut self,
        session: &SessionId,
        matches: impl Fn(&Generated) -> bool,
    ) -> usize {
        let Some(turn) = self.by_session.get_mut(session) else {
            return 0;
        };
        let before = turn.deferred.len();
        turn.deferred.retain(|generated| !matches(generated));
        before - turn.deferred.len()
    }

    /// Records `line` as the settings that applied when a turn of `session` ended, in place
    /// of a line kept before.
    pub(super) fn settings_applied(&mut self, session: &SessionId, line: String) {
        self.entry(session).applied = Some(line);
    }

    /// Takes the line of settings kept for `session`; `None` when none is kept.
    pub(super) fn take_applied(&mut self, session: &SessionId) -> Option<String> {
        self.by_session
            .get_mut(session)
            .and_then(|turn| turn.applied.take())
    }

    /// Keeps `line` for `session` unless a line is kept already.
    pub(super) fn keep_applied(&mut self, session: &SessionId, line: String) {
        self.entry(session).applied.get_or_insert(line);
    }

    /// Drops everything kept for `session`.
    pub(super) fn forget(&mut self, session: &SessionId) {
        self.by_session.remove(session);
    }

    /// Whether `session`'s latest turn was stopped or ended as cancelled.
    pub(super) fn was_stopped(&self, session: &SessionId) -> bool {
        self.by_session
            .get(session)
            .is_some_and(|turn| turn.stopped)
    }

    /// The prompts deferred for `session`, oldest first; empty when there are none.
    pub(super) fn deferred(&self, session: &SessionId) -> impl Iterator<Item = &Generated> {
        self.by_session
            .get(session)
            .into_iter()
            .flat_map(|turn| turn.deferred.iter())
    }

    /// Whether `session` has an entry here.
    #[cfg(test)]
    pub(super) fn holds(&self, session: &SessionId) -> bool {
        self.by_session.contains_key(session)
    }

    /// Whether no prompt is deferred for any session.
    #[cfg(test)]
    pub(super) fn nothing_deferred(&self) -> bool {
        self.by_session
            .values()
            .all(|turn| turn.deferred.is_empty())
    }

    /// Who started `session`'s running turn, without taking it; `None` when nobody was
    /// recorded.
    #[cfg(test)]
    pub(super) fn origin(&self, session: &SessionId) -> Option<&TurnOrigin> {
        self.by_session
            .get(session)
            .and_then(|turn| turn.origin.as_ref())
    }

    /// The sessions that have an entry here, in no particular order.
    #[cfg(test)]
    pub(super) fn sessions(&self) -> impl Iterator<Item = &SessionId> {
        self.by_session.keys()
    }
}

/// What the end of a turn leaves: the status shown, the status its waiting permission
/// requests return the session to, whether it counts as stopped and whether the next deferred
/// prompt goes out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TurnEnd {
    /// The status the session shows now.
    pub(super) shown: Status,
    /// The status the session returns to once its requests are answered, `None` when none
    /// outlasts the turn.
    pub(super) outlast: Option<Status>,
    /// Whether the turn counts as stopped.
    pub(super) stopped: bool,
    /// Whether the next prompt deferred for the session goes out.
    pub(super) drain: bool,
}

/// What becomes of the permission requests that wait when a turn ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RequestsAtEnd {
    /// They are cancelled with the agent; a cancel the backend refuses lapses them.
    CancelWithAgent,
    /// They lapse: the agent can no longer receive the answers.
    Lapse,
    /// They stay and outlast the turn.
    Keep,
}

/// What becomes of the waiting permission requests when a turn ends as `outcome`: a turn
/// [`Cancelled`](StopReason::Cancelled) cancels them with the agent, a failed one lapses them,
/// and any other end keeps them.
pub(super) fn requests_at_end(outcome: &ChildOutcome) -> RequestsAtEnd {
    match outcome {
        ChildOutcome::Ended(StopReason::Cancelled) => RequestsAtEnd::CancelWithAgent,
        ChildOutcome::Ended(_) => RequestsAtEnd::Keep,
        ChildOutcome::Failed(_) => RequestsAtEnd::Lapse,
    }
}

/// What a turn that ends with `status` and `outcome` leaves while a permission request of the
/// session is `waiting` or not. Requests that wait outlast the turn: the session shows
/// [`WaitingForYou`](Status::WaitingForYou) and returns to `status` once they are answered.
/// Only a turn [`Cancelled`](StopReason::Cancelled) counts as stopped. The next deferred
/// prompt goes out when no request waits and the turn was not stopped.
pub(super) fn turn_end(status: Status, outcome: &ChildOutcome, waiting: bool) -> TurnEnd {
    let stopped = requests_at_end(outcome) == RequestsAtEnd::CancelWithAgent;
    TurnEnd {
        shown: if waiting {
            Status::WaitingForYou
        } else {
            status
        },
        outlast: waiting.then_some(status),
        stopped,
        drain: !waiting && !stopped,
    }
}

/// The status of a turn the agent starts: [`WaitingForYou`](Status::WaitingForYou) while a
/// permission request of the session is `waiting`, else [`Running`](Status::Running).
pub(super) fn started_status(waiting: bool) -> Status {
    if waiting {
        Status::WaitingForYou
    } else {
        Status::Running
    }
}

#[cfg(test)]
mod tests;
