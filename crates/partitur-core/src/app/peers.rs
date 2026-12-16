//! The rules and texts of the tools that look at the other sessions of the caller's project.
//!
//! `propose_session` lets a session that is neither an orchestrator nor a child propose one
//! new session of its project. The proposal is recorded as a split of one child is, and the
//! user approves or rejects it on the same card; the approved session starts at the top level
//! of the tree.
//!
//! `read_session` answers from memory when the session's transcript is loaded. Otherwise it
//! queues a load of the stored records on the store's queue, behind every write queued
//! before it, and answers when the load arrives, off the update loop. The call waits as a
//! [`PeerRead`] in [`Transcripts`](super::transcripts::Transcripts), under the load's id, and
//! `App::answer_read` answers it. A read answered from a load does not keep the transcript
//! in the app, so the session still counts as not opened. A session deleted before its read
//! is answered is refused as one of another project is, and a load that fails is answered
//! with the failure's text.
//!
//! The handlers of the tools are in `route/peers.rs`; this file holds [`PeerRead`], the error
//! results and the pure functions they use: which session may be read ([`readable`]), what a
//! read answers ([`page_answer`], [`read_answer`]), the repository a proposed session works in
//! ([`proposed_repository`]) and the lines of `list_sessions` ([`sessions_list`]).

use std::sync::Arc;

use super::sessions::Sessions;
use crate::ids::{ProjectId, RepositoryId, SessionId};
use crate::orchestrator::orchestrated_repositories;
use crate::peers::{not_in_project, pages, read_page, session_line};
use crate::project::Project;
use crate::record::TranscriptRecord;
use crate::session::{Scope, Session};
use crate::store::StoreError;
use crate::tool_call::{ToolAnswer, ToolReply};
use crate::transcript::Transcript;

/// A `read_session` call waiting for its load, kept by
/// [`Transcripts`](super::transcripts::Transcripts).
pub(super) struct PeerRead {
    /// The title of the session read, as it was when the call came.
    title: String,
    /// The page asked for, the last one when `None`.
    page: Option<usize>,
    /// Where the answer goes.
    reply: Arc<dyn ToolReply>,
}

impl PeerRead {
    /// A read of the session titled `title`, for `page`, answered through `reply`.
    pub(super) fn new(title: String, page: Option<usize>, reply: Arc<dyn ToolReply>) -> Self {
        Self { title, page, reply }
    }

    /// The title, the page and where the answer goes, taken apart.
    pub(super) fn into_parts(self) -> (String, Option<usize>, Arc<dyn ToolReply>) {
        (self.title, self.page, self.reply)
    }
}

#[cfg(test)]
impl PeerRead {
    /// A read of a session titled `title`, for the last page, answered through `reply`.
    pub(super) fn for_test(title: &str, reply: Arc<dyn ToolReply>) -> Self {
        Self::new(title.to_owned(), None, reply)
    }

    /// The title the read was made with.
    pub(super) fn title(&self) -> &str {
        &self.title
    }
}

/// The error result of `propose_session` with a blank prompt.
pub(super) const NO_PROMPT: &str = "propose_session needs a prompt";

/// The error result of `propose_session` without a repository from a session of a project
/// that has none.
pub(super) const NO_REPOSITORY: &str = "this project has no repository to start a session in";

/// The session `target` when it is a session of `caller_project`, `None` otherwise.
pub(super) fn readable<'s>(
    sessions: &'s Sessions,
    caller_project: &ProjectId,
    target: &SessionId,
) -> Option<&'s Session> {
    sessions
        .get(target)
        .filter(|session| session.project == *caller_project)
}

/// The answer to a `read_session` call of `target`, titled `title`: `page` of `transcript`,
/// the last one when `None`.
pub(super) fn page_answer(
    target: &SessionId,
    title: &str,
    transcript: &Transcript,
    page: Option<usize>,
) -> ToolAnswer {
    read_page(target, title, &pages(transcript.entries()), page)
}

/// The answer to a `read_session` call of `target`, titled `title`, for `page`, from the
/// `records` its load gave: refused as a session of another project when it was `deleted`
/// meanwhile, whatever the load gave; the page of the transcript the records build; the
/// load's failure as text.
pub(super) fn read_answer(
    target: &SessionId,
    title: &str,
    page: Option<usize>,
    deleted: bool,
    records: Result<Vec<TranscriptRecord>, Arc<StoreError>>,
) -> ToolAnswer {
    match records {
        _ if deleted => Err(not_in_project(target)),
        Ok(records) => page_answer(target, title, &Transcript::from_updates(&records), page),
        Err(error) => Err(error.to_string()),
    }
}

/// The repository a session proposed by `caller`, a session of `project`, works in: `given`
/// when there is one, else the caller's own, else, for a session of the whole project, the
/// first repository an orchestrator would work on; [`NO_REPOSITORY`] when there is none.
pub(super) fn proposed_repository(
    given: Option<RepositoryId>,
    caller: &Session,
    project: &Project,
) -> Result<RepositoryId, &'static str> {
    match (given, &caller.scope) {
        (Some(repository), _) => Ok(repository),
        (None, Scope::Repository(repository)) => Ok(repository.clone()),
        (None, Scope::Project) => orchestrated_repositories(project)
            .first()
            .map(|repository| repository.id.clone())
            .ok_or(NO_REPOSITORY),
    }
}

/// The answer to `list_sessions` called by `caller`: the sessions of its project under
/// `sessions:`, one line each, the live ones newest first, then the archived ones newest
/// first; `gate_word` gives the word of the gate a session waits at.
pub(super) fn sessions_list(
    sessions: &Sessions,
    caller: &Session,
    gate_word: impl Fn(&SessionId) -> Option<&'static str>,
) -> String {
    let mut listed: Vec<_> = sessions
        .all()
        .iter()
        .filter(|session| session.project == caller.project)
        .collect();
    listed.sort_by_key(|session| {
        (
            session.archived.is_some(),
            std::cmp::Reverse(session.created_at),
        )
    });
    let lines: Vec<String> = listed
        .into_iter()
        .map(|session| session_line(session, &caller.id, gate_word(&session.id)))
        .collect();
    format!("sessions:\n{}", lines.join("\n"))
}

#[cfg(test)]
mod tests;
