//! The transcripts of the sessions, as far as they are loaded in this process, and the loads
//! that bring them in.
//!
//! A session's transcript is unloaded until something needs it. [`Transcripts::need`] then
//! makes it loading under a load id it draws from [`Ids`], and returns the [`LoadAsk`] the
//! router queues on the store; while it is loading or loaded, nothing more is asked. While the
//! load is on its way, [`Transcripts::record`] keeps every record the session gets aside, since
//! the load sees only the writes queued before it, and [`Transcripts::wait`] keeps what waits
//! for the transcript, in the order it came. A loaded transcript gets every record at once; an
//! unloaded or failed one gets none, and its next load reads them from the store.
//!
//! A `read_session` call of a session that is not loaded waits here too, under a load id of its
//! own: [`Transcripts::read`] draws it and returns the [`LoadAsk`], and leaves the session's
//! own state as it was, so a read never satisfies or disturbs a transcript load, nor the other
//! way round. The component is the only owner of load ids, and [`Transcripts::answered`] tells
//! the answer to a load by its id: a read that waited for it, the awaited load of a transcript,
//! or none of them. A read is looked up first.
//!
//! The answer to a transcript load counts only when the session is loading under that id: it
//! then hands back the records kept aside and what waited ([`Arrived`]), and leaves the session
//! unloaded while the router builds the transcript and puts it in with [`Transcripts::loaded`],
//! or marks it [failed](Transcripts::failed_load). A failed transcript stays failed until
//! something needs it again. The component never runs what waited, and never answers a read:
//! the router does. A read waits until its load arrives, also when its session is deleted
//! meanwhile ([`Transcripts::forget`] leaves the reads); the router then has it refused.
//!
//! The views show a session's transcript as [`Transcripts::shown`] tells: the loaded one, an
//! empty one while it loads or after its load failed, and none when it was never asked for.
//!
//! The component also keeps whether every session has its search file: false until the store
//! says so once ([`Transcripts::indexed`]), true from then on.

use std::collections::{HashMap, VecDeque};
use std::sync::LazyLock;

use super::generated::Generated;
use super::ids::Ids;
use super::peers::PeerRead;
use crate::backend::{ChildOutcome, TurnOrigin};
use crate::ids::{ProjectId, SessionId};
use crate::record::TranscriptRecord;
use crate::store::LoadId;
use crate::tool_call::ToolCall;
use crate::transcript::Transcript;
use crate::view_model::LoadedTranscripts;

/// What the views of a session show while its transcript loads or after its load failed.
static NOT_LOADED: LazyLock<Transcript> = LazyLock::new(Transcript::default);

/// Where the transcript of a session stands in this process, when it is not unloaded.
#[expect(
    clippy::large_enum_variant,
    reason = "a session's transcript is loaded for most of its life, so a box would only add a \
              step to every update"
)]
enum TranscriptState {
    /// Its latest load failed; the next one is asked when something needs it again.
    Failed,
    /// The load `request` is queued behind the store's writes and has not arrived.
    Loading {
        /// The load's id; an answer with another id is dropped.
        request: LoadId,
        /// The records the session got after the load was queued, oldest first. The load does
        /// not hold them, so they are applied after it.
        later: Vec<TranscriptRecord>,
        /// What waits for the transcript, in the order it came.
        waiting: VecDeque<AfterLoad>,
    },
    /// Loaded, and kept up to date with every record the session gets.
    Loaded(Transcript),
}

/// What waits for a session's transcript to be loaded.
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(super) enum AfterLoad {
    /// A prompt Partitur generated for the session, delivered as
    /// [`deliver`](super::App::deliver) decides.
    Deliver(Generated),
    /// The end of the session's turn, reported to its parent as
    /// [`report_to_parent`](super::App::report_to_parent) describes.
    Report {
        /// How the turn ended.
        outcome: ChildOutcome,
        /// Who started it.
        origin: TurnOrigin,
        /// How many records the session had got since its load was queued when the turn
        /// ended: the report reads the transcript as far as them, not a prompt that went out
        /// after the turn.
        seen: usize,
    },
    /// A tool call whose answer reads the transcript, taken up again.
    Tool(ToolCall),
}

/// The load of a session's records to queue on the store.
#[cfg_attr(test, derive(Debug, Clone, PartialEq, Eq))]
pub(super) struct LoadAsk {
    /// The load's id.
    pub(super) request: LoadId,
    /// The project of the session.
    pub(super) project: ProjectId,
    /// The session whose records are loaded.
    pub(super) session: SessionId,
}

/// What an awaited load hands back: the records the session got while it was on its way and
/// what waited for it.
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(super) struct Arrived {
    /// The records the session got after the load was queued, oldest first.
    pub(super) later: Vec<TranscriptRecord>,
    /// What waited for the transcript, in the order it came.
    pub(super) waiting: VecDeque<AfterLoad>,
}

/// What the answer to a load is for.
pub(super) enum Answered {
    /// A `read_session` call waited for it.
    Read(PeerRead),
    /// The session is loading under it.
    Transcript(Arrived),
    /// Nothing waits for it any more.
    Stale,
}

/// The transcripts of the sessions opened in this process and their loads. A session without
/// an entry is unloaded.
#[derive(Default)]
pub(super) struct Transcripts {
    /// The sessions that are loading, failed or loaded.
    states: HashMap<SessionId, TranscriptState>,
    /// The `read_session` calls whose loads are queued, by load; their answers are not kept.
    reads: HashMap<LoadId, PeerRead>,
    /// Whether every session has its search file.
    search_indexed: bool,
}

impl Transcripts {
    /// The loaded transcript of `session`, `None` while it is not loaded.
    pub(super) fn get(&self, session: &SessionId) -> Option<&Transcript> {
        match self.states.get(session)? {
            TranscriptState::Loaded(transcript) => Some(transcript),
            TranscriptState::Failed | TranscriptState::Loading { .. } => None,
        }
    }

    /// The transcript the views of `session` show: the loaded one, an empty one while it
    /// loads or after its load failed, and `None` when it was never asked for.
    pub(super) fn shown(&self, session: &SessionId) -> Option<&Transcript> {
        match self.states.get(session)? {
            TranscriptState::Loaded(transcript) => Some(transcript),
            TranscriptState::Failed | TranscriptState::Loading { .. } => Some(&NOT_LOADED),
        }
    }

    /// The store said every session has its search file.
    pub(super) fn indexed(&mut self) {
        self.search_indexed = true;
    }

    /// Whether every session has its search file: `false` until [`indexed`](Self::indexed).
    pub(super) fn search_indexed(&self) -> bool {
        self.search_indexed
    }

    /// Whether the load of `session`'s transcript is on its way.
    pub(super) fn loading(&self, session: &SessionId) -> bool {
        matches!(
            self.states.get(session),
            Some(TranscriptState::Loading { .. })
        )
    }

    /// Whether the latest load of `session`'s transcript failed.
    pub(super) fn failed(&self, session: &SessionId) -> bool {
        matches!(self.states.get(session), Some(TranscriptState::Failed))
    }

    /// Whether `session`'s transcript was asked for: it is loaded, loading or failed.
    #[cfg(test)]
    pub(super) fn opened(&self, session: &SessionId) -> bool {
        self.states.contains_key(session)
    }

    /// Makes `session`'s transcript loaded and empty, for a session made in this process.
    /// A session that is loading is replaced, and its kept records and waiting entries are
    /// dropped; no caller does this today.
    pub(super) fn start_empty(&mut self, session: &SessionId) {
        self.states.insert(
            session.clone(),
            TranscriptState::Loaded(Transcript::default()),
        );
    }

    /// Makes `session`, a session of `project`, loading under the next load id, with nothing
    /// kept aside or waiting, and returns the load to queue; `None`, and no change, when it is
    /// loaded or loading already.
    pub(super) fn need(
        &mut self,
        session: &SessionId,
        project: ProjectId,
        ids: &mut Ids,
    ) -> Option<LoadAsk> {
        if matches!(
            self.states.get(session),
            Some(TranscriptState::Loading { .. } | TranscriptState::Loaded(_))
        ) {
            return None;
        }
        let request = ids.load();
        self.states.insert(
            session.clone(),
            TranscriptState::Loading {
                request,
                later: Vec::new(),
                waiting: VecDeque::new(),
            },
        );
        Some(LoadAsk {
            request,
            project,
            session: session.clone(),
        })
    }

    /// Keeps `then` waiting for `session`'s transcript, behind what waits already; a report
    /// gets as `seen` the number of records kept aside so far. The entry is dropped when the
    /// session is not loading, so the caller must have made it loading first, as
    /// `with_transcript` does.
    pub(super) fn wait(&mut self, session: &SessionId, then: AfterLoad) {
        let Some(TranscriptState::Loading { later, waiting, .. }) = self.states.get_mut(session)
        else {
            return;
        };
        let mut then = then;
        if let AfterLoad::Report { seen, .. } = &mut then {
            *seen = later.len();
        }
        waiting.push_back(then);
    }

    /// Applies `record` to `session`'s transcript when it is loaded, keeps it aside for after
    /// the load when it is loading, and drops it otherwise.
    pub(super) fn record(&mut self, session: &SessionId, record: &TranscriptRecord) {
        match self.states.get_mut(session) {
            Some(TranscriptState::Loaded(transcript)) => transcript.apply(record),
            Some(TranscriptState::Loading { later, .. }) => later.push(record.clone()),
            Some(TranscriptState::Failed) | None => {}
        }
    }

    /// Keeps `read`, a `read_session` call of `session`, a session of `project`, under the next
    /// load id and returns the load to queue. The session's own transcript does not change.
    pub(super) fn read(
        &mut self,
        session: SessionId,
        project: ProjectId,
        read: PeerRead,
        ids: &mut Ids,
    ) -> LoadAsk {
        let request = ids.load();
        self.reads.insert(request, read);
        LoadAsk {
            request,
            project,
            session,
        }
    }

    /// Takes what the answer to the load `request` of `session` is for: the read that waited
    /// for it, else the transcript load of `session` under it, which leaves the session
    /// unloaded; [`Answered::Stale`], and no change, otherwise.
    pub(super) fn answered(&mut self, request: LoadId, session: &SessionId) -> Answered {
        if let Some(read) = self.reads.remove(&request) {
            return Answered::Read(read);
        }
        self.arrived(request, session)
            .map_or(Answered::Stale, Answered::Transcript)
    }

    /// Takes what the load `request` of `session` brings when the session is loading under
    /// that id, and leaves the session unloaded; `None`, and no change, otherwise.
    fn arrived(&mut self, request: LoadId, session: &SessionId) -> Option<Arrived> {
        if !matches!(
            self.states.get(session),
            Some(TranscriptState::Loading { request: expected, .. }) if *expected == request
        ) {
            return None;
        }
        match self.states.remove(session)? {
            TranscriptState::Loading { later, waiting, .. } => Some(Arrived { later, waiting }),
            TranscriptState::Failed | TranscriptState::Loaded(_) => None,
        }
    }

    /// Makes `transcript` the loaded transcript of `session`. A session that is loading is
    /// replaced, and its kept records and waiting entries are dropped; no caller does this
    /// today, the router calls it after [`answered`](Self::answered) left the session unloaded.
    pub(super) fn loaded(&mut self, session: &SessionId, transcript: Transcript) {
        self.states
            .insert(session.clone(), TranscriptState::Loaded(transcript));
    }

    /// Marks the latest load of `session`'s transcript failed. A session that is loading is
    /// replaced, and its kept records and waiting entries are dropped; no caller does this
    /// today, the router calls it after [`answered`](Self::answered) left the session unloaded.
    pub(super) fn failed_load(&mut self, session: &SessionId) {
        self.states.insert(session.clone(), TranscriptState::Failed);
    }

    /// Drops `session` and hands back what waited for its load, empty when nothing did.
    pub(super) fn forget(&mut self, session: &SessionId) -> VecDeque<AfterLoad> {
        match self.states.remove(session) {
            Some(TranscriptState::Loading { waiting, .. }) => waiting,
            Some(TranscriptState::Failed | TranscriptState::Loaded(_)) | None => VecDeque::new(),
        }
    }

    /// Makes `session` unloaded, as if it had never been opened.
    #[cfg(test)]
    pub(super) fn unload(&mut self, session: &SessionId) {
        self.states.remove(session);
    }

    /// The sessions loading with something waiting for their transcript.
    #[cfg(test)]
    pub(super) fn stranded(&self) -> Vec<&SessionId> {
        self.states
            .iter()
            .filter(|(_, state)| {
                matches!(state, TranscriptState::Loading { waiting, .. } if !waiting.is_empty())
            })
            .map(|(session, _)| session)
            .collect()
    }
}

impl LoadedTranscripts for Transcripts {
    fn transcript(&self, session: &SessionId) -> Option<&Transcript> {
        self.get(session)
    }
}

/// The records a session's transcript is built from when its load arrives ([`joined`]), with
/// how many of them the load itself read.
#[derive(Debug, PartialEq)]
pub(super) struct Joined {
    /// The records the load read, then the ones the session got while it was on its way.
    pub(super) records: Vec<TranscriptRecord>,
    /// How many of `records` the load read.
    pub(super) loaded: usize,
}

/// The records of a transcript whose load read `loaded`, with `later`, the records the session
/// got while the load was on its way, applied after them, so each record shows once.
pub(super) fn joined(mut loaded: Vec<TranscriptRecord>, later: Vec<TranscriptRecord>) -> Joined {
    let count = loaded.len();
    loaded.extend(later);
    Joined {
        records: loaded,
        loaded: count,
    }
}

/// The tool calls among `waiting`, in order: of what waited for a transcript that will not
/// come, only they are answered; the rest is dropped.
pub(super) fn tool_calls(waiting: VecDeque<AfterLoad>) -> impl Iterator<Item = ToolCall> {
    waiting.into_iter().filter_map(|then| match then {
        AfterLoad::Tool(call) => Some(call),
        AfterLoad::Deliver(_) | AfterLoad::Report { .. } => None,
    })
}

/// The transcript of the first `loaded + seen` of `records`: what a load of `loaded` records
/// shows with the first `seen` records that came after it; `None` when there are fewer.
pub(super) fn as_seen(
    records: &[TranscriptRecord],
    loaded: usize,
    seen: usize,
) -> Option<Transcript> {
    records
        .get(..loaded.saturating_add(seen))
        .map(Transcript::from_updates)
}

#[cfg(test)]
mod tests;
