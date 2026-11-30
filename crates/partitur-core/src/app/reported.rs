//! The `report_workspace` tool: a session's agent tells Partitur about a branch it made or
//! switched to, and maybe a worktree it added, and Partitur records the report once git
//! confirms it.
//!
//! A plain session and a child may report; an orchestrator, which makes no branches, is
//! refused. A report names its repository by directory name, or none for the caller's own: a
//! session of one repository reports in it, a session of the whole project in the project's
//! only repository. A blank branch, a repository the project does not have, and no repository
//! named in a project with none or several are refused at once, and nothing is asked.
//!
//! Otherwise one read-only git request reads the repository and, when a worktree is named, the
//! folder git resolves that worktree's path to; a relative path counts from the session's
//! folder. The call is answered when git has answered. The branch must be one of the
//! repository's local branches, and a named worktree must be one git lists at the resolved
//! folder, not prunable, with the branch checked out. A worktree that turns out to be the main
//! checkout is recorded as no worktree, since the agent added none. A confirmed report is kept
//! on the session with the time, unless the same repository, branch and worktree are kept
//! already; the answer says which. A session deleted while git answered is told so, and several
//! reports may wait at once, each for its own request. Partitur does not act on what is
//! recorded.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::git_work::Work;
use super::tools::DELETED_SESSION;
use super::{App, AppError};
use crate::git::{GitAnswer, GitError, GitQuery, Head};
use crate::ids::{GitRequestId, RepositoryId, SessionId};
use crate::orchestrator::orchestrated_repositories;
use crate::project::Repository;
use crate::session::{ReportedWorkspace, Scope};
use crate::tool_call::{ToolAnswer, ToolReply};

/// The answer to a report that was recorded.
const RECORDED: &str = "recorded";

/// The answer to a report that repeats one already recorded.
const ALREADY_RECORDED: &str = "already recorded";

/// The answer to a report with a blank branch.
const NO_BRANCH_GIVEN: &str = "report_workspace needs a branch";

/// The answer to a report from an orchestrator.
pub(super) const NOT_FOR_ORCHESTRATORS: &str = "an orchestrator makes no branches or worktrees";

/// The answer to a report without a repository from a session of a project that has none.
const NO_REPOSITORY: &str = "this project has no repository";

/// The answer to a report without a repository from a session of a project that has several.
const NAME_THE_REPOSITORY: &str = "name the repository with repository";

/// The answer to a report whose git answers lack the reading of the repository.
const NO_ANSWER: &str = "git gave no answer";

/// A `report_workspace` call waiting for git: what it reported and where its answer goes.
pub(super) struct PendingReport {
    /// Where the answer to the call goes.
    reply: Arc<dyn ToolReply>,
    /// The repository reported in.
    repository: Repository,
    /// The branch reported, trimmed.
    branch: String,
    /// The worktree reported, counted from the session's folder when it was relative.
    worktree: Option<PathBuf>,
}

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
    pub(super) fn report_workspace(
        &mut self,
        session: &SessionId,
        repository: Option<RepositoryId>,
        branch: &str,
        worktree: Option<PathBuf>,
        reply: &Arc<dyn ToolReply>,
    ) -> Result<Option<ToolAnswer>, AppError> {
        let branch = branch.trim();
        if branch.is_empty() {
            return Ok(Some(Err(NO_BRANCH_GIVEN.to_owned())));
        }
        let caller = self.session(session)?;
        let project = self.project(&caller.project)?;
        let wanted = match (repository, &caller.scope) {
            (Some(id), _) => id,
            (None, Scope::Repository(id)) => id.clone(),
            (None, Scope::Project) => match orchestrated_repositories(project).as_slice() {
                [] => return Ok(Some(Err(NO_REPOSITORY.to_owned()))),
                [only] => only.id.clone(),
                _ => return Ok(Some(Err(NAME_THE_REPOSITORY.to_owned()))),
            },
        };
        let Some(repository) = project
            .repositories
            .iter()
            .find(|repository| repository.id == wanted)
        else {
            return Ok(Some(Err(format!(
                "{} is not a repository of this project",
                wanted.as_str()
            ))));
        };
        let worktree = worktree.map(|path| caller.cwd.join(path));
        let mut queries = vec![GitQuery::Inspect(repository.path.clone())];
        queries.extend(worktree.clone().map(GitQuery::Toplevel));
        let pending = PendingReport {
            reply: Arc::clone(reply),
            repository: repository.clone(),
            branch: branch.to_owned(),
            worktree,
        };
        let work = Work::WorkspaceReport {
            session: session.clone(),
        };
        let request = self.git_work.query(&*self.git, work, queries)?;
        self.workspace_reports.insert(request, pending);
        Ok(None)
    }

    /// Takes the `answers` of git to the `report_workspace` call of `session` that `request`
    /// served, and answers the call: with a refusal, or after recording the report and saving
    /// the session list. An answer nobody waits for changes nothing.
    pub(super) fn workspace_report_read(
        &mut self,
        session: &SessionId,
        request: GitRequestId,
        answers: Vec<Result<GitAnswer, GitError>>,
    ) {
        let Some(pending) = self.workspace_reports.remove(&request) else {
            return;
        };
        let worktree = match confirmed(&pending, answers) {
            Ok(worktree) => worktree,
            Err(refusal) => {
                pending.reply.send(Err(refusal));
                return;
            }
        };
        let at = self.clock.now();
        let Ok(reporter) = self.session_mut(session) else {
            pending.reply.send(Err(DELETED_SESSION.to_owned()));
            return;
        };
        let added = reporter.add_reported(ReportedWorkspace {
            repository: pending.repository.id.clone(),
            branch: pending.branch.clone(),
            worktree,
            at,
        });
        let project = reporter.project.clone();
        self.save_sessions(&project);
        let answer = if added { RECORDED } else { ALREADY_RECORDED };
        pending.reply.send(Ok(answer.to_owned()));
    }
}

/// Checks `pending` against git's `answers`, the reading of its repository and, when it named
/// a worktree, the folder git resolved that to. Returns the worktree to record, `None` for
/// none or the main checkout, or the refusal.
fn confirmed(
    pending: &PendingReport,
    answers: Vec<Result<GitAnswer, GitError>>,
) -> Result<Option<PathBuf>, String> {
    let repository = &pending.repository.name;
    let branch = &pending.branch;
    let mut answers = answers.into_iter();
    let info = match answers.next() {
        Some(Ok(GitAnswer::Repo(info))) => info,
        Some(Err(error)) => return Err(error.to_string()),
        _ => return Err(NO_ANSWER.to_owned()),
    };
    if !info.branches.iter().any(|known| &known.name == branch) {
        return Err(format!("branch {branch} does not exist in {repository}"));
    }
    let Some(reported) = &pending.worktree else {
        return Ok(None);
    };
    let not_a_worktree = || format!("{} is not a worktree of {repository}", reported.display());
    let Some(Ok(GitAnswer::Folder(resolved))) = answers.next() else {
        return Err(not_a_worktree());
    };
    let Some((index, found)) = info
        .worktrees
        .iter()
        .enumerate()
        .find(|(_, listed)| listed.path == resolved)
    else {
        return Err(not_a_worktree());
    };
    if found.prunable {
        return Err(format!("the worktree at {} is gone", resolved.display()));
    }
    let head = match &found.head {
        Head::Branch(name) if name == branch => return Ok(listed(index, &resolved)),
        Head::Branch(name) => name.clone(),
        Head::Detached(sha) => format!("detached {sha}"),
    };
    Err(format!(
        "{} has {head} checked out, not {branch}",
        resolved.display()
    ))
}

/// The worktree to record for the one git lists at `index`, at `path`: `None` for the main
/// checkout, which git lists first.
fn listed(index: usize, path: &Path) -> Option<PathBuf> {
    (index > 0).then(|| path.to_path_buf())
}

#[cfg(test)]
mod tests;
