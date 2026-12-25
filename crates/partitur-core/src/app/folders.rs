//! Whether the folders new worktrees would go to exist, asked of the files port in the
//! background.
//!
//! The branch box of the session being prepared and the children of a proposed split refuse
//! a worktree whose folder exists already. Whether it does is asked through the files port
//! each time the box or a card is checked because something changed, or Create or Approve
//! is pressed, unless an answer for that folder is on its way already; the latest answer
//! for each folder is kept. A check that only takes in what arrived asks only about folders
//! never asked about, so an answer never starts the next question.
//!
//! A folder counts as missing until its first answer arrives: nothing is shown meanwhile,
//! and when the answer says it exists, the branch box is checked again at once and the split
//! cards on their next check, which follows every answer. Create and Approve always ask anew
//! when pressed, and their fresh reading of the repositories waits for those answers too, so
//! they decide on what the folder holds after the press, whichever answer comes first: a
//! folder that exists by then refuses them with `<path> already exists`.
//!
//! An answer to a question older than one already answered about the same folder is
//! dropped, so answers that arrive out of order never undo a newer one. Only the answers
//! about folders still shown, by the branch box or by a split card whose proposal is
//! undecided, are kept.
//!
//! The folders draw the id of each question from [`Ids`] and return it with its query as a
//! [`FilesAsk`], which the router sends to the port. Taking an answer in says whether a
//! question waited for it; the router then checks the branch box and the split cards again
//! and has the answers about folders nothing shows forgotten.

use std::collections::HashMap;

use super::files_ask::FilesAsk;
use super::ids::{FilesOwner, Ids};
use crate::files::{FilesAnswer, FilesError, FilesQuery, FilesRequestId};
use crate::ids::ProposalId;
use crate::machine_path::MachinePath;

/// What shows the folders new worktrees would go to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Owner {
    /// The branch box of the session being prepared.
    Draft,
    /// The split card of an undecided proposal.
    Proposal(ProposalId),
}

/// What the app knows about the folders new worktrees would go to.
#[derive(Debug, Default)]
pub(super) struct Folders {
    /// Whether each folder exists, by the answer to the newest question about it that was
    /// answered, with that question.
    known: HashMap<MachinePath, (FilesRequestId, bool)>,
    /// The questions on their way, each with the folder it asks about.
    asked: Vec<(FilesRequestId, MachinePath)>,
    /// The folders each owner shows now.
    shown: HashMap<Owner, Vec<MachinePath>>,
}

impl Folders {
    /// Whether the latest answer about `path` says it exists; `false` before the first.
    pub(super) fn exists(&self, path: &MachinePath) -> bool {
        self.known.get(path).is_some_and(|(_, exists)| *exists)
    }

    /// Whether `owner` shows any folders now.
    #[cfg(test)]
    pub(super) fn shows(&self, owner: &Owner) -> bool {
        self.shown.contains_key(owner)
    }

    /// The proposals whose split cards show folders now. Test-only, because its one reader,
    /// `holds_anything_for`, is.
    #[cfg(test)]
    pub(super) fn proposals(&self) -> impl Iterator<Item = &ProposalId> {
        self.shown.keys().filter_map(|owner| match owner {
            Owner::Proposal(proposal) => Some(proposal),
            Owner::Draft => None,
        })
    }

    /// Records that `owner` shows the folders `paths` now, and forgets the answers about
    /// folders nothing shows any more.
    pub(super) fn show(&mut self, owner: Owner, paths: Vec<MachinePath>) {
        self.shown.insert(owner, paths);
        self.forget_unshown();
    }

    /// Records that `owner` shows no folders any more, as [`show`](Self::show) does.
    pub(super) fn hide(&mut self, owner: &Owner) {
        self.shown.remove(owner);
        self.forget_unshown();
    }

    /// Forgets the answers about folders nothing shows.
    pub(super) fn forget_unshown(&mut self) {
        let shown = &self.shown;
        self.known
            .retain(|path, _| shown.values().any(|paths| paths.contains(path)));
    }

    /// Asks whether the folder `path` exists, unless that is on its way already; with
    /// `again` unset, only when it was never answered either. Returns the request to send to
    /// the port, under the next files id drawn for the folders, or `None` when nothing is
    /// asked.
    pub(super) fn ask(
        &mut self,
        path: &MachinePath,
        again: bool,
        ids: &mut Ids,
    ) -> Option<FilesAsk> {
        if self.asked.iter().any(|(_, asked)| asked == path)
            || (!again && self.known.contains_key(path))
        {
            return None;
        }
        Some(self.ask_now(path, ids))
    }

    /// Asks whether the folder `path` exists, even while an answer is on its way, under the
    /// next files id drawn for the folders; the request to send to the port.
    pub(super) fn ask_now(&mut self, path: &MachinePath, ids: &mut Ids) -> FilesAsk {
        let request = ids.files(FilesOwner::Folders);
        self.asked.push((request, path.clone()));
        FilesAsk {
            request,
            queries: vec![FilesQuery::Resolve(vec![path.clone()])],
        }
    }

    /// Takes the `answers` to the question `request` asked about a folder, and returns
    /// whether a question waited for them; answers no question waits for change nothing. A
    /// folder the port could not tell about counts as missing, and an answer to an older
    /// question than the one known is dropped. Nothing is forgotten here; see
    /// [`forget_unshown`](Self::forget_unshown).
    pub(super) fn answered(
        &mut self,
        request: FilesRequestId,
        answers: &[Result<FilesAnswer, FilesError>],
    ) -> bool {
        let Some(at) = self.asked.iter().position(|(asked, _)| *asked == request) else {
            return false;
        };
        let (_, path) = self.asked.remove(at);
        let exists = matches!(
            answers.first(),
            Some(Ok(FilesAnswer::Resolved(resolved)))
                if resolved.iter().any(|fact| fact.given == path && fact.canonical.is_some())
        );
        // An answer to an older question than the one known says less about the folder now.
        if self
            .known
            .get(&path)
            .is_none_or(|(newest, _)| *newest < request)
        {
            self.known.insert(path, (request, exists));
        }
        true
    }
}

#[cfg(test)]
mod tests;
