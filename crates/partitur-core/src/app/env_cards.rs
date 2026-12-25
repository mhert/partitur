//! The Env tab's Git card: the background reading of git behind it, per session.
//!
//! While the UI says the Env tab is open, the current session is read when the tab opens,
//! whenever a turn of that session ends, however it ended (a crashed agent's included), and
//! when it is restored. A reading is one read-only request: `Inspect` of the session's
//! repository, `Changes` in the session's folder and `Toplevel` of that folder. Only a live
//! session that runs in a repository is read; an archived one is not, since its worktree may
//! be gone. A reading the git port cannot queue shows on the card as failed, with the reason,
//! instead of being reported to the caller.
//!
//! The answer applies only while it is the latest reading of its session, so a later reading
//! supersedes an earlier one. It finds the worktree git lists at the session's folder, as the
//! session recorded it when the reading was asked or as git resolves it, and records its head
//! and the uncommitted count; a folder git does not list, or a query that failed, is recorded
//! with the reason. What the reading found that the session keeps, the folder as git resolved
//! it and the branch it is on, is handed out as an [`EnvRead`]; saving it is not the card's.
//! A deleted session's card is forgotten with it, and the answer to its reading changes
//! nothing.

use std::collections::HashMap;

use super::git_ask::GitAsk;
use super::ids::{GitOwner, Ids};
use super::sessions::Sessions;
use crate::git::{GitAnswer, GitError, GitQuery, Head, RepoInfo};
use crate::git_card::LiveGit;
use crate::ids::{GitRequestId, SessionId};
use crate::machine_path::MachinePath;

#[cfg(test)]
mod tests;

/// What the card reads: the session `sessions` shows, its repository's path and its folder, when
/// the session is live and runs in a repository its project still has.
pub(super) fn target(sessions: &Sessions) -> Option<(SessionId, MachinePath, MachinePath)> {
    let session = sessions.get(sessions.current()?)?;
    if session.archived.is_some() {
        return None;
    }
    let project = sessions.project(&session.project)?;
    let found = project.repository_of(&session.scope)?;
    Some((session.id.clone(), found.path.clone(), session.cwd.clone()))
}

/// What a session's latest reading found that the session keeps: the folder as git resolved
/// it when the worktree was found, and the branch when the reading found one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EnvRead {
    /// The session read.
    pub(super) session: SessionId,
    /// The folder as git resolved it, when the worktree was found.
    pub(super) folder: Option<MachinePath>,
    /// The branch the worktree is on, when it is on one.
    pub(super) branch: Option<String>,
}

/// A reading in flight: its request and the folder of the session when it was asked.
#[derive(Debug, Clone)]
struct Reading {
    /// The request; its answer is the only one taken.
    request: GitRequestId,
    /// The folder the session worked in when the reading was asked.
    folder: MachinePath,
}

/// One session's card: the reading in flight, if any, and what the card shows.
#[derive(Debug, Clone)]
struct Card {
    /// The latest reading, while it is in flight.
    reading: Option<Reading>,
    /// What the card shows.
    live: LiveGit,
}

/// Whether the Env tab is showing, and the Git card of each session read since.
#[derive(Debug, Default)]
pub(super) struct EnvCards {
    /// Whether the UI shows the Env tab, so a turn's end reads git again for its card.
    open: bool,
    /// The card of each session that was read. Keyed by session, since the latest reading of a
    /// session wins; a reading is found by its request with a search.
    cards: HashMap<SessionId, Card>,
}

impl EnvCards {
    /// Records whether the Env tab is showing.
    pub(super) fn set_open(&mut self, open: bool) {
        self.open = open;
    }

    /// Whether the Env tab is showing.
    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    /// Whether restoring `family` reads git again for the shown session's card: only when the
    /// session `sessions` shows is of the family and the Env tab is showing.
    pub(super) fn rechecks_on_restore(&self, sessions: &Sessions, family: &[SessionId]) -> bool {
        self.open && sessions.shows_any(family)
    }

    /// Whether the end of a turn of `session` reads git again for its card: only when
    /// `sessions` shows `session` and the Env tab is showing.
    pub(super) fn rechecks_after_turn(&self, sessions: &Sessions, session: &SessionId) -> bool {
        self.is_open() && sessions.is_current(session)
    }

    /// Returns a reading of `session`, which works in `folder` of `repository`, under a new
    /// id; the session's card shows it checking and waits for this reading only.
    pub(super) fn check(
        &mut self,
        session: SessionId,
        repository: MachinePath,
        folder: MachinePath,
        ids: &mut Ids,
    ) -> GitAsk {
        let request = ids.git(GitOwner::EnvCheck);
        let queries = vec![
            GitQuery::Inspect(repository),
            GitQuery::Changes(folder.clone()),
            GitQuery::Toplevel(folder.clone()),
        ];
        let card = Card {
            reading: Some(Reading { request, folder }),
            live: LiveGit::Checking,
        };
        self.cards.insert(session, card);
        GitAsk { request, queries }
    }

    /// The reading `ask` was refused with `error`: its card shows it failed and waits for
    /// nothing.
    pub(super) fn refused(&mut self, ask: &GitAsk, error: &str) {
        if let Some((_, card, _)) = self.take_reading(ask.request) {
            card.live = LiveGit::Failed(error.to_owned());
        }
    }

    /// Shows the `answers` to the reading `request` on its card and returns what it found
    /// that the session keeps; `None` unless it is the latest reading of a session's card.
    pub(super) fn read(
        &mut self,
        request: GitRequestId,
        answers: Vec<Result<GitAnswer, GitError>>,
    ) -> Option<EnvRead> {
        let (session, card, asked) = self.take_reading(request)?;
        let (live, folder) = reading(&asked.folder, answers);
        let branch = match &live {
            LiveGit::Read {
                head: Head::Branch(name),
                ..
            } => Some(name.clone()),
            _ => None,
        };
        card.live = live;
        Some(EnvRead {
            session: session.clone(),
            folder,
            branch,
        })
    }

    /// Forgets the reading `request`, whose event was of a kind it has no use for; its card
    /// keeps what it shows.
    pub(super) fn drop_request(&mut self, request: GitRequestId) {
        self.take_reading(request);
    }

    /// What the card of `session` shows: its latest reading, or nothing checked.
    pub(super) fn live(&self, session: &SessionId) -> LiveGit {
        self.cards
            .get(session)
            .map_or(LiveGit::NotChecked, |card| card.live.clone())
    }

    /// Drops the cards of `family`; the answers to their readings change nothing then.
    pub(super) fn forget(&mut self, family: &[SessionId]) {
        for session in family {
            self.cards.remove(session);
        }
    }

    /// Whether `session` has a card, read or with a reading out.
    #[cfg(test)]
    pub(super) fn reads_for(&self, session: &SessionId) -> bool {
        self.cards.contains_key(session)
    }

    /// Takes the reading `request` from the card waiting for it, with the card and its session;
    /// `None` when no card waits for it.
    fn take_reading(&mut self, request: GitRequestId) -> Option<(&SessionId, &mut Card, Reading)> {
        self.cards.iter_mut().find_map(|(session, card)| {
            let asked = card.reading.take_if(|asked| asked.request == request)?;
            Some((session, card, asked))
        })
    }
}

/// What the answers to `[Inspect, Changes, Toplevel]` of a session in `folder` tell the
/// card, and the folder as git resolved it when the worktree was found.
fn reading(
    folder: &MachinePath,
    answers: Vec<Result<GitAnswer, GitError>>,
) -> (LiveGit, Option<MachinePath>) {
    let mut answers = answers.into_iter();
    let info = match answers.next() {
        Some(Ok(GitAnswer::Repo(info))) => info,
        other => return (failed(other), None),
    };
    let uncommitted = match answers.next() {
        Some(Ok(GitAnswer::Changes(count))) => count,
        other => return (failed(other), None),
    };
    let top = match answers.next() {
        Some(Ok(GitAnswer::Folder(top))) => top,
        other => return (failed(other), None),
    };
    match head_at(&info, folder, &top) {
        Some(head) => (
            LiveGit::Read {
                head: head.clone(),
                uncommitted,
            },
            Some(top),
        ),
        None => (
            LiveGit::Failed(format!(
                "git does not list {} as a worktree",
                folder.display()
            )),
            None,
        ),
    }
}

/// A failed reading for an `answer` that is not the one asked for: the error's text, or a
/// note that git answered something else.
fn failed(answer: Option<Result<GitAnswer, GitError>>) -> LiveGit {
    match answer {
        Some(Err(error)) => LiveGit::Failed(error.to_string()),
        _ => LiveGit::Failed("git gave an unexpected answer".into()),
    }
}

/// The head of the worktree `info` lists at `folder`, as the session records it or as git
/// resolved it to `top`, a prunable one aside.
fn head_at<'a>(info: &'a RepoInfo, folder: &MachinePath, top: &MachinePath) -> Option<&'a Head> {
    info.worktrees
        .iter()
        .find(|worktree| !worktree.prunable && (worktree.path == *top || worktree.path == *folder))
        .map(|worktree| &worktree.head)
}
