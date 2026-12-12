//! Routes the `report_workspace` tool: looks up the caller and its project, hands the call to
//! [`WorkspaceReports`], queues the reading it asks for at the git port, and hands back a request
//! the port refused. What a report comes to once git has answered is performed here too.
//!
//! [`WorkspaceReports`]: crate::app::reported::WorkspaceReports

use std::path::PathBuf;
use std::sync::Arc;

use crate::app::reported::{ReportEffect, Reported};
use crate::app::{App, AppError};
use crate::ids::{RepositoryId, SessionId};
use crate::tool_call::{ToolAnswer, ToolReply};

impl App {
    /// `report_workspace`: refuses a blank branch or an unknown repository at once, and
    /// otherwise asks git about the repository and the worktree and answers through `reply`
    /// once git has answered; returns `None` then.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] or [`AppError::UnknownProject`] when the caller or
    /// its project does not exist, and [`AppError::Git`] when the git port cannot queue the
    /// request.
    pub(in crate::app) fn report_workspace(
        &mut self,
        session: &SessionId,
        repository: Option<RepositoryId>,
        branch: &str,
        worktree: Option<PathBuf>,
        reply: &Arc<dyn ToolReply>,
    ) -> Result<Option<ToolAnswer>, AppError> {
        // This repeats `App::session` and `App::project`: they borrow the whole `App`, while
        // `ids` and `workspace_reports` are borrowed mutably here.
        let found = self
            .sessions
            .iter()
            .find(|caller| &caller.id == session)
            .ok_or_else(|| AppError::UnknownSession(session.clone()))
            .and_then(|caller| {
                self.projects
                    .iter()
                    .find(|project| project.id == caller.project)
                    .map(|project| (caller, project))
                    .ok_or_else(|| AppError::UnknownProject(caller.project.clone()))
            });
        let ask = match self.workspace_reports.report(
            found,
            repository,
            branch,
            worktree,
            reply,
            &mut self.ids,
        )? {
            Reported::Answer(answer) => return Ok(Some(answer)),
            Reported::Ask(ask) => ask,
        };
        let request = ask.request;
        if let Err(error) = self.git.query(request, ask.queries.clone()) {
            self.workspace_reports.refused(&ask);
            self.ids.forget_git(request);
            return Err(AppError::Git(error));
        }
        self.git_queue.started(request, Vec::new());
        Ok(None)
    }

    /// Performs what a report that took git's answers in comes to: sends a refusal, or records
    /// the confirmed report on its session and answers.
    pub(in crate::app) fn perform_reports(&mut self, effect: ReportEffect) {
        match effect {
            ReportEffect::Reply { to, answer } => to.send(answer),
            ReportEffect::Record {
                session,
                report,
                to,
            } => self.record_reported(&session, report, &to),
        }
    }
}

#[cfg(test)]
mod tests;
