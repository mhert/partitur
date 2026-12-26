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
//! ([`proposed_repository`]), the child a call proposes ([`proposed_session`]), the lines of
//! `list_sessions` ([`sessions_list`]), how many rows an approval of a proposer's proposal may
//! have ([`check_rows`]) and how the sessions an approval starts begin, as children or as
//! siblings ([`approved_as`]): their parent, first prompt and skill, and the prompt that wakes
//! the proposer.

use std::sync::Arc;

use super::AppError;
use super::generated::Generated;
use super::sessions::Sessions;
use super::titles::clean_title;
use crate::backend::{ApprovedChild, ProposedChild};
use crate::ids::{ProjectId, RepositoryId, SessionId};
use crate::orchestrator::{children_started_prompt, orchestrated_repositories};
use crate::peers::{
    not_in_project, pages, read_page, session_line, session_started_prompt, sibling_note,
};
use crate::project::Project;
use crate::proposal_settings::Suggested;
use crate::record::TranscriptRecord;
use crate::session::{Scope, Session, TitleSource, split_skill};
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
pub(super) const PROPOSE_SESSION_NEEDS_PROMPT: &str = "propose_session needs a prompt";

/// The error result of `propose_session` without a repository from a session of a project
/// that has none.
const NO_REPOSITORY: &str = "this project has no repository to start a session in";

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

/// The child a `propose_session` call proposes: it works in `repository`, starts with `prompt`
/// from `base`, suggests `suggested` and is titled `title` cleaned ([`clean_title`]), as
/// [given](TitleSource::Given). `checked_children` sets the title source again from the title,
/// a blank one becoming derived.
pub(super) fn proposed_session(
    repository: RepositoryId,
    title: &str,
    prompt: String,
    base: Option<String>,
    suggested: Suggested,
) -> ProposedChild {
    ProposedChild {
        repository,
        prompt,
        title: clean_title(title),
        title_source: TitleSource::Given,
        base,
        suggested,
    }
}

/// Why the approval of a session's proposal is refused when its card has not exactly one row.
const ONE_ROW: &str = "a proposed session has one row";

/// Whether an approval of a proposal of `proposer` may have `rows` rows: an orchestrator's
/// may have any number, any other proposer's proposed session exactly one.
///
/// # Errors
///
/// Returns [`AppError::InvalidChildren`] (`a proposed session has one row`) when a proposer
/// that is no orchestrator has not exactly one row.
pub(super) fn check_rows(proposer: &Session, rows: usize) -> Result<(), AppError> {
    if !proposer.role.is_orchestrator() && rows != 1 {
        return Err(AppError::InvalidChildren(ONE_ROW.into()));
    }
    Ok(())
}

/// What becomes of the skill of an approved session once its first prompt went out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum StartSkill {
    /// It keeps the skill its first prompt gave it.
    Kept,
    /// It is set to this skill, or to none.
    Set(Option<String>),
}

/// How the sessions the user approved on a proposal start, after who proposed them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Approved {
    /// The children of the orchestrator that proposed them, each prompted by it.
    Children,
    /// Top-level sessions proposed by a session that is no orchestrator, each prompted with
    /// `note`, the note that names the proposer, before its proposed prompt.
    Siblings {
        /// The note that names the proposer.
        note: String,
    },
}

/// How the sessions approved on a proposal of `proposer` start: as its
/// [children](Approved::Children) when it is an orchestrator, else as
/// [siblings](Approved::Siblings) after the [note](sibling_note) that names it.
pub(super) fn approved_as(proposer: &Session) -> Approved {
    if proposer.role.is_orchestrator() {
        Approved::Children
    } else {
        Approved::Siblings {
            note: sibling_note(&proposer.title, &proposer.id),
        }
    }
}

impl Approved {
    /// The parent of an approved session proposed by `proposer`: the proposer for a child,
    /// none for a sibling.
    pub(super) fn parent(&self, proposer: &SessionId) -> Option<SessionId> {
        match self {
            Self::Children => Some(proposer.clone()),
            Self::Siblings { .. } => None,
        }
    }

    /// The first prompt of an approved session proposed with `prompt`: the prompt from its
    /// orchestrator for a child; for a sibling, Partitur's prompt of a proposed session, which
    /// carries the note and `prompt`.
    pub(super) fn first_prompt(&self, prompt: &str) -> Generated {
        match self {
            Self::Children => Generated::FromOrchestrator(prompt.to_owned()),
            Self::Siblings { note } => Generated::Proposed {
                note: note.clone(),
                prompt: prompt.to_owned(),
            },
        }
    }

    /// What becomes of the skill of an approved session proposed with `prompt` once its first
    /// prompt went out: a sibling's first prompt starts with the note, so it is set to the
    /// [skill](split_skill) `prompt` starts with, or to none; a child keeps the one its first
    /// prompt gave it.
    pub(super) fn skill(&self, prompt: &str) -> StartSkill {
        match self {
            Self::Children => StartSkill::Kept,
            Self::Siblings { .. } => StartSkill::Set(split_skill(prompt).0),
        }
    }

    /// The prompt that wakes the proposer once `approved` started: a sibling alone is
    /// [announced as a session](session_started_prompt), anything else as
    /// [children](children_started_prompt).
    pub(super) fn wake(&self, approved: &[ApprovedChild]) -> String {
        match (self, approved) {
            (Self::Siblings { .. }, [sibling]) => session_started_prompt(sibling),
            _ => children_started_prompt(approved),
        }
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
