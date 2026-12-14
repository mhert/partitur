//! The removal after a delete, of what the user checked on the delete sheet of
//! [`Workspaces`](super::workspaces::Workspaces).
//!
//! Since a session can start using a worktree or branch after the sheet read it, the sessions
//! left are asked again when the delete queues its removals and again when git has read the
//! repository afresh: what one of them works in or on by then is kept, a worktree's branch
//! with it, and reported.
//!
//! Deleting removes only what the user checked on a line git has answered and whose
//! repository is not busy. Each repository is read again right before its removal, which
//! keeps it busy until the removal has run, and each checked worktree or branch is removed
//! only while it still is what the sheet showed. The main checkout is never removed, a
//! branch checked out anywhere except in the worktree removed just before it is never
//! deleted, and a Worktree session's branch goes only with its worktree. A branch still held
//! by a worktree whose folder is gone, one git considers prunable, is offered but cannot be
//! checked, since git refuses to delete it until that worktree is pruned. Every checked step
//! of one repository runs in one request, in order, by force. What is checked on a line
//! whose repository turned busy meanwhile is kept, and reported.

use super::git_work::Work;
use super::workspaces::Confirmed;
use super::workspaces::sheet::{
    Removal, Removing, ShownBranch, ShownWorktree, branch_kept, change_count, is_merged,
    removal_queries, repository_of, unreadable, worktree_kept,
};
use super::{App, AppError};
use crate::git::{GitAnswer, GitError, GitStep};
use crate::ids::ProjectId;
use crate::project::Repository;
use crate::session::Session;

impl App {
    /// Queues the fresh reading of every repository where `confirmed` removes something, for
    /// the removal that follows; returns why a checked line in a busy repository was kept and
    /// the errors of queueing the readings.
    pub(super) fn remove_checked(
        &mut self,
        project: &ProjectId,
        confirmed: &Confirmed,
    ) -> Vec<AppError> {
        let mut failures = Vec::new();
        let mut removals: Vec<Removal> = Vec::new();
        for (repository, removing) in &confirmed.lines {
            let mut removing = removing.clone();
            let held = self.hold_back(project, repository, &mut removing);
            if !held.is_empty() {
                failures.push(AppError::CleanupKept {
                    repository: repository.name.clone(),
                    reason: held.join("; "),
                });
            }
            if removing.worktree.is_none() && removing.branch.is_none() {
                continue;
            }
            if self.git_queue.is_busy(&repository.path) {
                let repository = repository.name.clone();
                let reason = format!("{repository} is busy with another branch change");
                failures.push(AppError::CleanupKept { repository, reason });
                continue;
            }
            match removals
                .iter_mut()
                .find(|removal| removal.repository.path == repository.path)
            {
                Some(removal) => removal.members.push(removing),
                None => removals.push(Removal {
                    project: project.clone(),
                    repository: repository.clone(),
                    members: vec![removing],
                }),
            }
        }
        for removal in removals {
            let repository = removal.repository.name.clone();
            let held = vec![removal.repository.path.clone()];
            let queries = removal_queries(&removal);
            let work = Work::RemoveCheck(removal);
            if let Err(error) = self.git_query_holding(work, queries, held) {
                failures.push(AppError::Cleanup { repository, error });
            }
        }
        failures
    }

    /// Plans `removal` again from the fresh reading `answers` of its repository and queues
    /// the steps that still remove what the sheet showed.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Cleanup`] when the git port cannot queue the removal and
    /// [`AppError::CleanupKept`] when something checked was kept.
    pub(super) fn removal_checked(
        &mut self,
        removal: &Removal,
        answers: Vec<Result<GitAnswer, GitError>>,
    ) -> Result<(), AppError> {
        let repository = removal.repository.name.clone();
        let mut answers = answers.into_iter();
        let info = match answers.next() {
            Some(Ok(GitAnswer::Repo(info))) => info,
            other => {
                return Err(AppError::CleanupKept {
                    repository,
                    reason: unreadable(other),
                });
            }
        };
        let path = &removal.repository.path;
        let mut steps = Vec::new();
        let mut kept = Vec::new();
        for member in &removal.members {
            let mut removed = None;
            if let Some(shown) = &member.worktree {
                let changes = change_count(answers.next());
                let reason = self
                    .worktree_held(&removal.project, shown)
                    .or_else(|| worktree_kept(&info, shown, changes));
                if let Some(reason) = reason {
                    kept.push(reason);
                } else {
                    steps.push(GitStep::RemoveWorktree {
                        repository: path.clone(),
                        path: shown.path.clone(),
                    });
                    removed = Some(shown.path.as_path());
                }
            }
            if let Some(shown) = &member.branch {
                let merged = is_merged(answers.next());
                let with_kept_worktree = member
                    .worktree
                    .as_ref()
                    .filter(|_| removed.is_none())
                    .map(|worktree| {
                        let path = worktree.path.display();
                        format!("branch {} stays with the worktree {path}", shown.name)
                    });
                let reason = with_kept_worktree
                    .or_else(|| self.branch_held(&removal.project, &removal.repository, shown))
                    .or_else(|| branch_kept(&info, shown, merged, removed));
                match reason {
                    Some(reason) => kept.push(reason),
                    None => steps.push(GitStep::DeleteBranch {
                        repository: path.clone(),
                        branch: shown.name.clone(),
                    }),
                }
            }
        }
        if !steps.is_empty() {
            let work = Work::Remove {
                project: removal.project.clone(),
                repository: repository.clone(),
            };
            if let Err(error) = self.git_run(work, steps) {
                if kept.is_empty() {
                    return Err(AppError::Cleanup { repository, error });
                }
                kept.push(format!("nothing else was removed: {error}"));
            }
        }
        if kept.is_empty() {
            Ok(())
        } else {
            Err(AppError::CleanupKept {
                repository,
                reason: kept.join("; "),
            })
        }
    }
}

impl App {
    /// Takes out of `removing` in `repository` of `project` what a session of the project
    /// works in or on now, the branch of a worktree kept with it, and returns why. The deleted
    /// family is gone by then, so every session left counts.
    fn hold_back(
        &self,
        project: &ProjectId,
        repository: &Repository,
        removing: &mut Removing,
    ) -> Vec<String> {
        let mut held = Vec::new();
        if let Some(shown) = &removing.worktree
            && let Some(reason) = self.worktree_held(project, shown)
        {
            held.push(reason);
            if let Some(branch) = removing.branch.take() {
                let path = shown.path.display();
                held.push(format!(
                    "branch {} stays with the worktree {path}",
                    branch.name
                ));
            }
            removing.worktree = None;
        }
        if let Some(shown) = &removing.branch
            && let Some(reason) = self.branch_held(project, repository, shown)
        {
            held.push(reason);
            removing.branch = None;
        }
        held
    }

    /// Why the worktree `shown` is kept because a session of `project` works in it now,
    /// `None` when none does.
    fn worktree_held(&self, project: &ProjectId, shown: &ShownWorktree) -> Option<String> {
        let users = self.sessions.iter().filter(|session| {
            session.project == *project
                && std::iter::once(&session.cwd)
                    .chain(&session.resolved_cwd)
                    .any(|folder| shown.folders.contains(folder))
        });
        let path = shown.path.display();
        in_use_by(users).map(|users| format!("worktree {path} is {users}"))
    }

    /// Why the branch `shown` of `repository` is kept because a session of `project` works
    /// on it now, `None` when none does.
    fn branch_held(
        &self,
        project: &ProjectId,
        repository: &Repository,
        shown: &ShownBranch,
    ) -> Option<String> {
        let known = self.project(project).ok()?;
        let users = self.sessions.iter().filter(|session| {
            session.project == *project
                && session.workspace.branch() == Some(shown.name.as_str())
                && repository_of(known, session).is_some_and(|at| at.id == repository.id)
        });
        in_use_by(users).map(|users| format!("branch {} is {users}", shown.name))
    }
}

/// `in use by "<title>"` for the first of `users`, with ` and <n> more` for more than one;
/// `None` for none.
fn in_use_by<'a>(mut users: impl Iterator<Item = &'a Session>) -> Option<String> {
    let first = users.next()?;
    Some(match users.count() {
        0 => format!("in use by \"{}\"", first.title),
        more => format!("in use by \"{}\" and {more} more", first.title),
    })
}
