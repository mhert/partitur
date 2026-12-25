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
//!
//! [`WorkspaceReports`] keeps the calls waiting for git. It sees no port and no clock: it draws
//! the id of each request from [`Ids`] and returns the request as a [`GitAsk`], which the router
//! queues; a request the port refused is handed back through [`WorkspaceReports::refused`].
//! Taking git's answers in returns a refusal to send, or the confirmed report, which the router
//! records on the session with the time and answers as [`answer`] says.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use super::AppError;
use super::git_ask::GitAsk;
use super::ids::{GitOwner, Ids};
use crate::git::{GitAnswer, GitError, GitQuery, Head};
use crate::ids::{GitRequestId, RepositoryId, SessionId};
use crate::machine_path::MachinePath;
use crate::orchestrator::orchestrated_repositories;
use crate::project::{Project, Repository};
use crate::session::{Scope, Session};
use crate::tool_call::{ToolAnswer, ToolReply};

/// The answer to a report that was recorded.
const RECORDED: &str = "recorded";

/// The answer to a report that repeats one already recorded.
const ALREADY_RECORDED: &str = "already recorded";

/// The answer to a report with a blank branch.
const NO_BRANCH_GIVEN: &str = "report_workspace needs a branch";

/// The answer to a report without a repository from a session of a project that has none.
const NO_REPOSITORY: &str = "this project has no repository";

/// The answer to a report without a repository from a session of a project that has several.
const NAME_THE_REPOSITORY: &str = "name the repository with repository";

/// The answer to a report whose git answers lack the reading of the repository.
const NO_ANSWER: &str = "git gave no answer";

/// A `report_workspace` call waiting for git: who reported what, and where its answer goes.
#[derive(Debug)]
struct PendingReport {
    /// The session that called the tool.
    session: SessionId,
    /// Where the answer to the call goes.
    reply: Arc<dyn ToolReply>,
    /// The repository reported in.
    repository: Repository,
    /// The branch reported, trimmed.
    branch: String,
    /// The worktree reported, counted from the session's folder when it was relative.
    worktree: Option<MachinePath>,
}

/// What a `report_workspace` call comes to at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Reported {
    /// The call is answered with this, and nothing is asked.
    Answer(ToolAnswer),
    /// Queue this request at git; the call is answered once git has answered.
    Ask(GitAsk),
}

/// A report git confirmed, to be kept on the session that made it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Confirmed {
    /// The repository reported in.
    pub(super) repository: RepositoryId,
    /// The branch reported.
    pub(super) branch: String,
    /// The worktree reported as git resolved it, `None` for none or the main checkout.
    pub(super) worktree: Option<MachinePath>,
}

/// What a report that took git's answers in asks the router to do.
#[derive(Debug)]
pub(super) enum ReportEffect {
    /// Send `answer` to the call.
    Reply {
        /// Where the answer to the call goes.
        to: Arc<dyn ToolReply>,
        /// The answer.
        answer: ToolAnswer,
    },
    /// Keep `report` on `session` with the time, save the session list, and answer the call
    /// through `to` whether it was recorded or kept already; a session deleted meanwhile is
    /// told so.
    Record {
        /// The session that made the report.
        session: SessionId,
        /// The report git confirmed.
        report: Confirmed,
        /// Where the answer to the call goes.
        to: Arc<dyn ToolReply>,
    },
}

/// The `report_workspace` calls waiting for git, by the request that serves each.
#[derive(Debug, Default)]
pub(super) struct WorkspaceReports {
    /// The calls waiting, by request.
    pending: HashMap<GitRequestId, PendingReport>,
}

impl WorkspaceReports {
    /// Takes the `report_workspace` call of the session and project in `found` that reports
    /// `branch` in `repository`, or in the caller's own, and maybe `worktree`. A blank branch
    /// is refused before `found` is looked at, and an unknown repository, or none named where
    /// the caller has none of its own, is refused at once; nothing is asked then. Otherwise the
    /// call waits, with `reply`, for the reading it returns, under the next git id drawn for
    /// the reports.
    ///
    /// # Errors
    ///
    /// Returns the error in `found` when the caller or its project does not exist.
    pub(super) fn report(
        &mut self,
        found: Result<(&Session, &Project), AppError>,
        repository: Option<RepositoryId>,
        branch: &str,
        worktree: Option<PathBuf>,
        reply: &Arc<dyn ToolReply>,
        ids: &mut Ids,
    ) -> Result<Reported, AppError> {
        let branch = branch.trim();
        if branch.is_empty() {
            return Ok(Reported::Answer(Err(NO_BRANCH_GIVEN.to_owned())));
        }
        let (caller, project) = found?;
        let wanted = match (repository, &caller.scope) {
            (Some(id), _) => id,
            (None, Scope::Repository(id)) => id.clone(),
            (None, Scope::Project) => match orchestrated_repositories(project).as_slice() {
                [] => return Ok(Reported::Answer(Err(NO_REPOSITORY.to_owned()))),
                [only] => only.id.clone(),
                _ => return Ok(Reported::Answer(Err(NAME_THE_REPOSITORY.to_owned()))),
            },
        };
        let Some(repository) = project
            .repositories
            .iter()
            .find(|repository| repository.id == wanted)
        else {
            return Ok(Reported::Answer(Err(format!(
                "{} is not a repository of this project",
                wanted.as_str()
            ))));
        };
        let worktree = worktree.map(|path| caller.cwd.join(path));
        let mut queries = vec![GitQuery::Inspect(repository.path.clone())];
        queries.extend(worktree.clone().map(GitQuery::Toplevel));
        let request = ids.git(GitOwner::Reports);
        self.pending.insert(
            request,
            PendingReport {
                session: caller.id.clone(),
                reply: Arc::clone(reply),
                repository: repository.clone(),
                branch: branch.to_owned(),
                worktree,
            },
        );
        Ok(Reported::Ask(GitAsk { request, queries }))
    }

    /// Forgets the call waiting for `ask`, which the git port refused; its answer never comes.
    pub(super) fn refused(&mut self, ask: &GitAsk) {
        self.pending.remove(&ask.request);
    }

    /// Takes git's `answers` to `request` and returns what the call waiting for it comes to:
    /// a refusal to send, or the report git confirmed, to record. `None` when no call waits
    /// for `request`.
    pub(super) fn answered(
        &mut self,
        request: GitRequestId,
        answers: Vec<Result<GitAnswer, GitError>>,
    ) -> Option<ReportEffect> {
        let pending = self.pending.remove(&request)?;
        Some(match confirmed(&pending, answers) {
            Ok(worktree) => ReportEffect::Record {
                session: pending.session,
                report: Confirmed {
                    repository: pending.repository.id,
                    branch: pending.branch,
                    worktree,
                },
                to: pending.reply,
            },
            Err(refusal) => ReportEffect::Reply {
                to: pending.reply,
                answer: Err(refusal),
            },
        })
    }
}

/// Checks `pending` against git's `answers`, the reading of its repository and, when it named
/// a worktree, the folder git resolved that to. Returns the worktree to record, `None` for
/// none or the main checkout, or the refusal.
fn confirmed(
    pending: &PendingReport,
    answers: Vec<Result<GitAnswer, GitError>>,
) -> Result<Option<MachinePath>, String> {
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
fn listed(index: usize, path: &MachinePath) -> Option<MachinePath> {
    (index > 0).then(|| path.clone())
}

/// The answer to a confirmed report: [`RECORDED`] when it was `added` to the session,
/// [`ALREADY_RECORDED`] when the session kept it already.
pub(super) fn answer(added: bool) -> &'static str {
    if added { RECORDED } else { ALREADY_RECORDED }
}

#[cfg(test)]
mod tests;
