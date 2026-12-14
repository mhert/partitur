//! The git work around a session's workspace once the session is created: the undo of what a
//! create or an approval made, and what deleting a session offers to remove from git.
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
//! What a line offers can be shared with sessions outside the family: every other session of
//! the project, archived ones included, since restoring them must find their work. A
//! worktree is in use by those whose folder, or the folder git resolved theirs to, is that
//! worktree, compared as recorded and in its canonical form; a branch by those whose
//! workspace names it in the same repository. A session whose folder has the branch checked
//! out holds it too, through the rules for a checked-out branch of the removal. The sheet
//! names them, in the order the project lists them, and what is in use is never removed, also
//! when the user checked it; the rest of the delete goes ahead.
//!
//! The sheet is kept by its session, and each sheet knows the requests of its reading, so an
//! answer reaches only the sheet that waits for it. Confirming a delete takes the sheet, with
//! what the user checked on the lines git has answered.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use self::sheet::{Line, Offer, Removing, Sheet, line_queries, removing};
use super::files_ask::FilesAsk;
use super::git_ask::GitAsk;
use super::ids::{FilesOwner, GitOwner, Ids};
use super::workspace::Undo;
use crate::files::{FilesAnswer, FilesError, FilesQuery, FilesRequestId};
use crate::git::{GitAnswer, GitError, GitStep};
use crate::ids::{GitRequestId, SessionId};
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
    pub(in crate::app) lines: Vec<(Repository, Removing)>,
}

/// The undos at git and the delete sheets, by request and by session.
#[derive(Debug, Default)]
pub(super) struct Workspaces {
    /// The undos out, with the name of the repository each step restores, in step order.
    undos: HashMap<GitRequestId, Vec<String>>,
    /// The latest delete sheet of each top-level session that has one.
    sheets: HashMap<SessionId, Sheet>,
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
        let worktrees: Vec<PathBuf> = sheet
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
    /// when its repository is; empty when it has none.
    pub(super) fn view(
        &self,
        session: &SessionId,
        busy: &dyn Fn(&Path) -> bool,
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
