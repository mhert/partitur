//! The handlers of the tools that look at the other sessions of the caller's project:
//! `list_sessions`, `read_session` and `propose_session`. Which session may be read, what a
//! read answers, the repository a proposed session works in and the lines of `list_sessions`
//! are pure functions in `peers.rs`, next to [`PeerRead`], the `read_session` call that waits
//! for its load.

use std::sync::Arc;

use crate::app::peers::{
    PROPOSE_SESSION_NEEDS_PROMPT, PeerRead, page_answer, proposed_repository, read_answer,
    readable, sessions_list,
};
use crate::app::splits::checked_children;
use crate::app::titles::clean_title;
use crate::app::{App, AppError};
use crate::backend::ProposedChild;
use crate::ids::{RepositoryId, SessionId};
use crate::orchestrator::PROPOSAL_RECORDED;
use crate::peers::not_in_project;
use crate::proposal_settings::Suggested;
use crate::record::TranscriptRecord;
use crate::session::TitleSource;
use crate::store::StoreError;
use crate::tool_call::{PeerTool, ToolAnswer, ToolReply};
use crate::workflow;

impl App {
    /// Answers a peer tool called by `caller`: `list_sessions` and `propose_session` at once,
    /// `read_session` at once or, for a transcript not in memory, later through `reply`, when
    /// this returns `None`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `caller` does not exist.
    pub(in crate::app) fn peer_tool(
        &mut self,
        caller: &SessionId,
        tool: PeerTool,
        reply: &Arc<dyn ToolReply>,
    ) -> Result<Option<ToolAnswer>, AppError> {
        match tool {
            PeerTool::ListSessions => self.list_sessions(caller).map(|list| Some(Ok(list))),
            PeerTool::ProposeSession {
                repository,
                title,
                prompt,
                base,
                suggested,
            } => self
                .propose_session(caller, repository, &title, prompt, base, suggested)
                .map(Some),
            PeerTool::ReadSession { session, page } => {
                self.read_session(caller, &session, page, reply)
            }
        }
    }

    /// `read_session`: `page` of the transcript of `target`, the last one when `None`, if
    /// `target` is a session of the caller's project ([`readable`]). A transcript in memory is
    /// answered at once; any other is loaded through the store's queue and answered through
    /// `reply` once the load arrives, and `None` is returned.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `caller` does not exist.
    fn read_session(
        &mut self,
        caller: &SessionId,
        target: &SessionId,
        page: Option<usize>,
        reply: &Arc<dyn ToolReply>,
    ) -> Result<Option<ToolAnswer>, AppError> {
        let project = self.session(caller)?.project.clone();
        let Some(read) = readable(&self.sessions, &project, target) else {
            return Ok(Some(Err(not_in_project(target))));
        };
        let title = read.title.clone();
        if let Some(transcript) = self.transcript(target) {
            return Ok(Some(page_answer(target, &title, transcript, page)));
        }
        let read = PeerRead::new(title, page, Arc::clone(reply));
        let ask = self
            .transcripts
            .read(target.clone(), project, read, &mut self.ids);
        self.perform_load(ask);
        Ok(None)
    }

    /// Answers `read`, a `read_session` call of `target`, with the records its load gave, or
    /// with why they could not be read; a session deleted meanwhile is refused as one of
    /// another project is ([`read_answer`]).
    pub(in crate::app) fn answer_read(
        &self,
        target: &SessionId,
        read: PeerRead,
        records: Result<Vec<TranscriptRecord>, Arc<StoreError>>,
    ) {
        let (title, page, reply) = read.into_parts();
        let deleted = self.sessions.is_deleted(target);
        reply.send(read_answer(target, &title, page, deleted, records));
    }

    /// `propose_session`: records one proposed session in `repository`, the caller's own when
    /// it is `None` (for a session of the whole project, the repository an orchestrator
    /// would work on; [`proposed_repository`]), with the cleaned `title`, `prompt`, suggested
    /// `base` and other `suggested` settings, and answers at once as `propose_children` does.
    /// A blank title is derived from the prompt.
    ///
    /// The call is refused, and nothing recorded, when the prompt is blank, the repository is
    /// not one of the project's, the caller names none and the project has none, or it
    /// suggests a backend or model the project does not allow.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] or [`AppError::UnknownProject`] when the caller or its
    /// project does not exist.
    fn propose_session(
        &mut self,
        caller: &SessionId,
        repository: Option<RepositoryId>,
        title: &str,
        prompt: String,
        base: Option<String>,
        suggested: Suggested,
    ) -> Result<ToolAnswer, AppError> {
        if prompt.trim().is_empty() {
            return Ok(Err(PROPOSE_SESSION_NEEDS_PROMPT.to_owned()));
        }
        let session = self.session(caller)?;
        let project = self.project(&session.project)?;
        let repository = match proposed_repository(repository, session, project) {
            Ok(repository) => repository,
            Err(refusal) => return Ok(Err(refusal.to_owned())),
        };
        let child = ProposedChild {
            repository,
            prompt,
            title: clean_title(title),
            title_source: TitleSource::Given,
            base,
            suggested,
        };
        let children = match checked_children(project, vec![child]) {
            Ok(children) => children,
            Err(refusal) => return Ok(Err(refusal)),
        };
        if let Some(refusal) = self.refused_children(caller, &children)? {
            return Ok(Err(refusal));
        }
        self.record_proposal(caller, children)?;
        Ok(Ok(PROPOSAL_RECORDED.to_owned()))
    }

    /// `list_sessions`: the caller's project's sessions under `sessions:`, one line each, as
    /// [`sessions_list`] lists them, each with the word of the gate it waits at.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `caller` does not exist.
    fn list_sessions(&self, caller: &SessionId) -> Result<String, AppError> {
        let session = self.session(caller)?;
        let standing = self.standing();
        Ok(sessions_list(&self.sessions, session, |id| {
            standing
                .gate_open(id)
                .map(|(module, kind)| workflow::gate_texts(module, &kind).word)
        }))
    }
}

#[cfg(test)]
mod tests;
