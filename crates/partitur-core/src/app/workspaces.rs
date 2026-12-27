//! The git work around a session's workspace once the session is created: the undo of what a
//! create or an approval made, what deleting a session offers to remove from git, and the
//! removal of what the user checked.
//!
//! An undo runs its steps as one request. Each step restores one repository, whose name is
//! kept by the request while it runs: a failed step is reported with the name of its
//! repository, and an undo that cannot be queued names every repository it restores, each
//! once, in step order.
//!
//! The delete sheet of a top-level session has one line per session of its family that made
//! a worktree or a branch, as its workspace records: a Worktree session offers both, a New
//! branch session its branch, and a session that added a worktree for an existing branch
//! only that worktree. A session that reused an existing branch or worktree, or works in the
//! repository as it was, made nothing and has no line. Its lines are read in the background
//! with one read-only git request: whether the worktree is still there and how many
//! uncommitted files it has, and whether the branch still exists, is merged into the base it
//! started from and is checked out somewhere. Since git lists the real paths of worktrees,
//! the worktrees the lines recorded are resolved through the files port alongside, and a line
//! counts as answered only once both have answered; a worktree that cannot be resolved is
//! compared as it was recorded. Only the answers to the latest reading of a sheet fill it.
//! A reading git refuses leaves every line offering nothing, and resolves nothing.
//!
//! What a line offers can be shared with sessions outside the family: every other session, of
//! any project, archived ones and those of closed projects included, since restoring or
//! reopening them must find their work. A worktree is in use by those whose folder, or the
//! folder git resolved theirs to, is that worktree or lies below it, compared as recorded and
//! in its canonical form by whole path components; a branch by those whose workspace names it
//! in a repository at the same path, as their projects record it, so a branch of the same
//! name in another repository is another branch. A session whose folder has the branch
//! checked out holds it too, through the rules for a checked-out branch of the removal. The
//! sheet names them, in the order they were added, and what is in use is never removed, also
//! when the user checked it; the rest of the delete goes ahead.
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
//!
//! The sheet is kept by its session, and each sheet knows the requests of its reading, so an
//! answer reaches only the sheet that waits for it. Confirming a delete takes the sheet, with
//! what the user checked on the lines git has answered. A removal's fresh reading and its run
//! are kept by their request, with the project they clean: the project is cleaning while one
//! of them is out. Who works in or on what is not kept here: it is read from the repository of
//! sessions, handed in as `&Sessions`, each time it is asked; a removal finds its own project
//! there.

use std::collections::HashMap;

use self::sheet::{
    Line, Offer, Removal, Removing, Sheet, hold_back, line_queries, plan, removal_queries,
    removing, unreadable,
};
use super::AppError;
use super::files_ask::FilesAsk;
use super::git_ask::GitAsk;
use super::ids::{FilesOwner, GitOwner, Ids};
use super::sessions::Sessions;
use super::workspace::Undo;
use crate::files::{FilesAnswer, FilesError, FilesQuery, FilesRequestId};
use crate::git::{GitAnswer, GitError, GitStep};
use crate::host::NotConnected;
use crate::ids::{GitRequestId, ProjectId, SessionId};
use crate::machine_path::MachinePath;
use crate::project::Repository;
use crate::view_model::CleanupView;

pub(super) mod sheet;

#[cfg(test)]
mod tests;

/// What the user checked on one line of the delete sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cleanup {
    /// The session the line is about.
    pub session: SessionId,
    /// Whether its worktree is removed.
    pub remove_worktree: bool,
    /// Whether its branch is deleted.
    pub delete_branch: bool,
}

/// An undo to run at git: the steps, under the id the outcome comes back with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct UndoRun {
    /// The id the outcome comes back under.
    pub(super) request: GitRequestId,
    /// The steps, run in order.
    pub(super) steps: Vec<GitStep>,
}

/// What the boxes of a delete check on the lines its sheet has answered: per line its
/// repository and what is removed there, in line order.
#[derive(Debug, Default)]
pub(super) struct Confirmed {
    /// Each checked line's repository and what is removed for its session, in line order.
    lines: Vec<(Repository, Removing)>,
}

/// Something checked that a delete keeps in `repository`, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Kept {
    /// The repository's name.
    pub(super) repository: String,
    /// Why, the reasons joined by `; `.
    pub(super) reason: String,
}

/// The fresh reading of a repository a delete removes something in: the reading, the name of
/// the repository and the repository it keeps busy until the removal has run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RemovalAsk {
    /// The reading.
    pub(super) ask: GitAsk,
    /// The repository's name.
    pub(super) repository: String,
    /// What it keeps busy.
    pub(super) held: Vec<MachinePath>,
}

/// What a delete comes to: what was kept, in line order, and the fresh readings to ask, one
/// per repository in the order of its first line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Removals {
    /// What was kept, and why.
    pub(super) kept: Vec<Kept>,
    /// The fresh readings.
    pub(super) asks: Vec<RemovalAsk>,
}

/// A removal to run at git: the steps, under the id the outcome comes back with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RemovalRun {
    /// The id the outcome comes back under.
    pub(super) request: GitRequestId,
    /// The steps, run in order.
    pub(super) steps: Vec<GitStep>,
}

/// What came of a removal's fresh reading: the name of its repository, why what is kept is
/// kept, and the run of the rest, when there is any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RemovalRead {
    /// The repository's name.
    pub(super) repository: String,
    /// Why something checked was kept, in member order.
    pub(super) kept: Vec<String>,
    /// The removal of the rest.
    pub(super) run: Option<RemovalRun>,
}

/// What a removal of `repository` reports once its run went to git, or did not: nothing when
/// nothing was `kept` and the run was not `refused`; the refusal alone when nothing was kept;
/// else why each thing was kept, joined, ended by the refusal when there is one.
///
/// # Errors
///
/// Returns [`AppError::Cleanup`] with the refusal when nothing was kept, else
/// [`AppError::CleanupKept`] when something was kept or the run was refused.
pub(super) fn removal_report(
    repository: String,
    mut kept: Vec<String>,
    refused: Option<GitError>,
) -> Result<(), AppError> {
    if let Some(error) = refused {
        if kept.is_empty() {
            return Err(AppError::Cleanup { repository, error });
        }
        kept.push(nothing_else_removed(&error));
    }
    if kept.is_empty() {
        Ok(())
    } else {
        Err(AppError::CleanupKept {
            repository,
            reason: kept_reason(&kept),
        })
    }
}

/// The reason given for what a repository kept: each of `reasons`, in order, joined by `; `.
fn kept_reason(reasons: &[String]) -> String {
    reasons.join("; ")
}

/// Why nothing but what was kept stays: git refused the run with `error`.
fn nothing_else_removed(error: &GitError) -> String {
    format!("nothing else was removed: {error}")
}

/// A removal at git: the project it cleans and the name of its repository.
#[derive(Debug)]
struct Running {
    project: ProjectId,
    repository: String,
}

/// The undos at git, the delete sheets, and the removals after a delete, by request and by
/// session.
#[derive(Debug, Default)]
pub(super) struct Workspaces {
    /// The undos out, with the name of the repository each step restores, in step order.
    undos: HashMap<GitRequestId, Vec<String>>,
    /// The latest delete sheet of each top-level session that has one.
    sheets: HashMap<SessionId, Sheet>,
    /// The fresh readings out, with what each removes as the sheet showed it.
    checks: HashMap<GitRequestId, Removal>,
    /// The removals out.
    runs: HashMap<GitRequestId, Running>,
}

impl Workspaces {
    /// Records `undo` as asked, under a new id, and returns it to run.
    pub(super) fn undo(&mut self, undo: Undo, ids: &mut Ids) -> UndoRun {
        let request = ids.git(GitOwner::Undo);
        self.undos.insert(request, undo.repositories);
        UndoRun {
            request,
            steps: undo.steps,
        }
    }

    /// Forgets the undo `run`, which git refused.
    pub(super) fn undo_refused(&mut self, run: &UndoRun) {
        self.undos.remove(&run.request);
    }

    /// Forgets the undo `request`, which ran up to the step at `done`, and returns the name of
    /// that step's repository, empty when there is no such step; `None` for a request no undo
    /// waits for.
    pub(super) fn undone(&mut self, request: GitRequestId, done: usize) -> Option<String> {
        self.undos
            .remove(&request)
            .map(|repositories| repositories.get(done).cloned().unwrap_or_default())
    }

    /// Makes `lines` the delete sheet of `session` and returns the reading of them, under a new
    /// id the sheet waits for; with no lines the session's sheet is dropped and nothing is
    /// asked.
    pub(super) fn open(
        &mut self,
        session: &SessionId,
        lines: Vec<Line>,
        ids: &mut Ids,
    ) -> Option<GitAsk> {
        if lines.is_empty() {
            self.sheets.remove(session);
            return None;
        }
        let queries = lines.iter().flat_map(line_queries).collect();
        let request = ids.git(GitOwner::CleanupCheck);
        let sheet = Sheet {
            request: Some(request),
            resolving: None,
            held: None,
            lines,
        };
        self.sheets.insert(session.clone(), sheet);
        Some(GitAsk { request, queries })
    }

    /// Makes `lines` the delete sheet of `session` without a reading, since git cannot be asked
    /// now; every line offers nothing.
    pub(super) fn open_unread(&mut self, session: &SessionId, mut lines: Vec<Line>) {
        for line in &mut lines {
            line.offer = Some(Offer::default());
        }
        let sheet = Sheet {
            request: None,
            resolving: None,
            held: None,
            lines,
        };
        self.sheets.insert(session.clone(), sheet);
    }

    /// The reading `ask` was refused: its sheet waits for nothing and every line offers
    /// nothing.
    pub(super) fn open_refused(&mut self, ask: &GitAsk) {
        let Some(sheet) = self.waiting_for(ask.request) else {
            return;
        };
        sheet.request = None;
        for line in &mut sheet.lines {
            line.offer = Some(Offer::default());
        }
    }

    /// The reading `ask` was accepted: when the lines of its sheet recorded worktrees, returns
    /// their resolution, under a new id the sheet waits for too.
    pub(super) fn open_accepted(&mut self, ask: &GitAsk, ids: &mut Ids) -> Option<FilesAsk> {
        let sheet = self.waiting_for(ask.request)?;
        let worktrees: Vec<MachinePath> = sheet
            .lines
            .iter()
            .filter_map(|line| line.worktree.clone())
            .collect();
        if worktrees.is_empty() {
            return None;
        }
        let request = ids.files(FilesOwner::Cleanup);
        sheet.resolving = Some(request);
        Some(FilesAsk {
            request,
            queries: vec![FilesQuery::Resolve(worktrees)],
        })
    }

    /// Takes the canonical forms of the recorded worktrees the files port resolved for
    /// `request`, and fills the lines of the sheet waiting for it when git has answered
    /// already. An answer no sheet waits for changes nothing.
    pub(super) fn resolved(
        &mut self,
        request: FilesRequestId,
        answers: Vec<Result<FilesAnswer, FilesError>>,
    ) {
        let Some(sheet) = self
            .sheets
            .values_mut()
            .find(|sheet| sheet.resolving == Some(request))
        else {
            return;
        };
        let resolved = match answers.into_iter().next() {
            Some(Ok(FilesAnswer::Resolved(resolved))) => resolved,
            _ => Vec::new(),
        };
        for line in &mut sheet.lines {
            line.canonical = line.worktree.as_ref().and_then(|worktree| {
                resolved
                    .iter()
                    .find(|fact| fact.given == *worktree)
                    .and_then(|fact| fact.canonical.clone())
            });
        }
        sheet.resolving = None;
        if let Some(answers) = sheet.held.take() {
            sheet.fill(answers);
        }
    }

    /// Fills the lines of the sheet waiting for `request` with the `answers` git gave, or
    /// keeps them while its worktrees are being resolved. An answer no sheet waits for changes
    /// nothing.
    pub(super) fn read(
        &mut self,
        request: GitRequestId,
        answers: Vec<Result<GitAnswer, GitError>>,
    ) {
        let Some(sheet) = self.waiting_for(request) else {
            return;
        };
        if sheet.resolving.is_some() {
            sheet.held = Some(answers);
            return;
        }
        sheet.fill(answers);
    }

    /// The lines of the delete sheet of `session`, as far as git has answered, each `busy`
    /// when its repository is and `unavailable` while git cannot be asked; empty when it has none.
    pub(super) fn view(
        &self,
        session: &SessionId,
        busy: &dyn Fn(&MachinePath) -> bool,
        unavailable: Option<&NotConnected>,
    ) -> Vec<CleanupView> {
        let Some(sheet) = self.sheets.get(session) else {
            return Vec::new();
        };
        sheet
            .lines
            .iter()
            .map(|line| CleanupView {
                session: line.session.clone(),
                title: line.title.clone(),
                repository: line.repository.name.clone(),
                loading: line.offer.is_none(),
                unavailable: unavailable.cloned(),
                busy: busy(&line.repository.path),
                worktree: line.offer.as_ref().and_then(|offer| offer.worktree.clone()),
                branch: line.offer.as_ref().and_then(|offer| offer.branch.clone()),
            })
            .collect()
    }

    /// Takes the delete sheet of `session` and returns what `boxes` check on the lines git
    /// has answered; empty when it has none.
    pub(super) fn confirm(&mut self, session: &SessionId, boxes: &[Cleanup]) -> Confirmed {
        let Some(sheet) = self.sheets.remove(session) else {
            return Confirmed::default();
        };
        let mut confirmed = Confirmed::default();
        for line in sheet.lines {
            let Some(offer) = &line.offer else {
                continue;
            };
            let Some(checked) = boxes.iter().find(|boxed| boxed.session == line.session) else {
                continue;
            };
            if let Some(removing) = removing(&line, offer, checked) {
                confirmed.lines.push((line.repository, removing));
            }
        }
        confirmed
    }

    /// Plans the removal of what `confirmed` checks in `project`, line by line: what one of
    /// the `sessions` works in or on now is held back and kept, a worktree's branch with it; a
    /// line with something left in a repository that is `busy` is kept too. The rest is read
    /// afresh, one reading per repository, each under a new id recorded as asked.
    pub(super) fn remove(
        &mut self,
        project: &ProjectId,
        confirmed: Confirmed,
        sessions: &Sessions,
        busy: &dyn Fn(&MachinePath) -> bool,
        ids: &mut Ids,
    ) -> Removals {
        let mut kept = Vec::new();
        let mut removals: Vec<Removal> = Vec::new();
        for (repository, mut removing) in confirmed.lines {
            let held = hold_back(sessions, &repository, &mut removing);
            if !held.is_empty() {
                kept.push(Kept {
                    repository: repository.name.clone(),
                    reason: kept_reason(&held),
                });
            }
            if removing.worktree.is_none() && removing.branch.is_none() {
                continue;
            }
            if busy(&repository.path) {
                let reason = format!("{} is busy with another branch change", repository.name);
                kept.push(Kept {
                    repository: repository.name,
                    reason,
                });
                continue;
            }
            match removals
                .iter_mut()
                .find(|removal| removal.repository.path == repository.path)
            {
                Some(removal) => removal.members.push(removing),
                None => removals.push(Removal {
                    project: project.clone(),
                    repository,
                    members: vec![removing],
                }),
            }
        }
        let asks = removals
            .into_iter()
            .map(|removal| {
                let request = ids.git(GitOwner::RemoveCheck);
                let asked = RemovalAsk {
                    ask: GitAsk {
                        request,
                        queries: removal_queries(&removal),
                    },
                    repository: removal.repository.name.clone(),
                    held: vec![removal.repository.path.clone()],
                };
                self.checks.insert(request, removal);
                asked
            })
            .collect();
        Removals { kept, asks }
    }

    /// Forgets the fresh reading `ask`, which git refused.
    pub(super) fn removal_refused(&mut self, ask: &GitAsk) {
        self.checks.remove(&ask.request);
    }

    /// Plans the removal waiting for `request` again from its fresh reading `answers`: what
    /// one of the `sessions` works in or on now, or what no longer is what the sheet showed, is
    /// kept; the rest is handed out to run under a new id, recorded as asked. A repository git
    /// could not read keeps everything. `None` for a request no removal waits for.
    pub(super) fn removal_read(
        &mut self,
        request: GitRequestId,
        answers: Vec<Result<GitAnswer, GitError>>,
        sessions: &Sessions,
        ids: &mut Ids,
    ) -> Option<RemovalRead> {
        let removal = self.checks.remove(&request)?;
        let repository = removal.repository.name.clone();
        let mut answers = answers.into_iter();
        let info = match answers.next() {
            Some(Ok(GitAnswer::Repo(info))) => info,
            other => {
                return Some(RemovalRead {
                    repository,
                    kept: vec![unreadable(other)],
                    run: None,
                });
            }
        };
        let (steps, kept) = plan(&removal, &info, answers, sessions);
        let run = (!steps.is_empty()).then(|| {
            let request = ids.git(GitOwner::Remove);
            self.runs.insert(
                request,
                Running {
                    project: removal.project.clone(),
                    repository: repository.clone(),
                },
            );
            RemovalRun { request, steps }
        });
        Some(RemovalRead {
            repository,
            kept,
            run,
        })
    }

    /// Forgets the removal `run`, which git refused.
    pub(super) fn run_refused(&mut self, run: &RemovalRun) {
        self.runs.remove(&run.request);
    }

    /// Forgets the removal `request`, which ran, and returns the name of its repository;
    /// `None` for a request no removal waits for.
    pub(super) fn removed(&mut self, request: GitRequestId) -> Option<String> {
        self.runs.remove(&request).map(|running| running.repository)
    }

    /// Forgets the undo, fresh reading or removal waiting for `request`, whose event was of a
    /// kind it has no use for.
    pub(super) fn drop_request(&mut self, request: GitRequestId) {
        self.undos.remove(&request);
        self.checks.remove(&request);
        self.runs.remove(&request);
    }

    /// Whether a fresh reading or a removal of `project` is out.
    pub(super) fn cleaning(&self, project: &ProjectId) -> bool {
        self.checks
            .values()
            .any(|removal| removal.project == *project)
            || self
                .runs
                .values()
                .any(|running| running.project == *project)
    }

    /// Drops the delete sheets of `family`; the answers to their readings change nothing then.
    pub(super) fn forget(&mut self, family: &[SessionId]) {
        for session in family {
            self.sheets.remove(session);
        }
    }

    /// Whether a delete sheet of `session` exists, or waits for its reading.
    #[cfg(test)]
    pub(super) fn reads_for(&self, session: &SessionId) -> bool {
        self.sheets.contains_key(session)
    }

    /// The sheet waiting for the reading `request`.
    fn waiting_for(&mut self, request: GitRequestId) -> Option<&mut Sheet> {
        self.sheets
            .values_mut()
            .find(|sheet| sheet.request == Some(request))
    }
}
