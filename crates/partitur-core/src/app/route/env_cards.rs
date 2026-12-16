//! Routes the Env tab's Git card of [`EnvCards`]: records whether the tab is open, asks
//! `env_cards::target` for the session to read, queues the reading the component hands out at
//! the git port, hands a reading the port refused back with the reason, and passes git's answer
//! on. What the answer found that the session keeps is saved through `keep_folder` and
//! `remember_branch` of `app.rs`, in that order.
//!
//! [`EnvCards`]: crate::app::env_cards::EnvCards

use crate::GitEvent;
use crate::app::{App, env_cards};
use crate::git_card::LiveGit;
use crate::ids::SessionId;

impl App {
    /// Records whether the Env tab is showing; `true` queues a reading of the current
    /// session, as [`check_env_git`](Self::check_env_git) does, and a read of its files
    /// through the files port, which the tab's instructions show once it arrives.
    pub fn set_env_open(&mut self, open: bool) {
        self.env_cards.set_open(open);
        if !open {
            return;
        }
        self.check_env_git();
        if let Some(current) = self.sessions.current().cloned() {
            // A current session is always known; a project gone since has no files to read.
            let _ = self.read_context(&current);
        }
    }

    /// Queues a reading of the current session's repository when the session is live and
    /// runs in a repository; does nothing otherwise. The card shows it checking until the
    /// answer arrives, or failed with the reason when the git port cannot queue it.
    pub fn check_env_git(&mut self) {
        let Some((session, repository, folder)) = env_cards::target(&self.sessions) else {
            return;
        };
        let ask = self
            .env_cards
            .check(session, repository, folder, &mut self.ids);
        match self.git.query(ask.request, ask.queries.clone()) {
            Ok(()) => self.git_queue.started(ask.request, Vec::new()),
            Err(error) => {
                self.env_cards.refused(&ask, &error.to_string());
                self.ids.forget_git(ask.request);
            }
        }
    }

    /// Reads the current session again, as [`check_env_git`](Self::check_env_git) does, when
    /// [`EnvCards::rechecks_after_turn`] says a turn of `session` that ended, however it ended,
    /// reads it.
    pub(in crate::app) fn recheck_env_git(&mut self, session: &SessionId) {
        if self.env_cards.rechecks_after_turn(&self.sessions, session) {
            self.check_env_git();
        }
    }

    /// Hands git's answer to a card's reading to the card waiting for it, and saves what it
    /// found that the session keeps: the folder as git resolved it, then the branch. An event
    /// of another kind forgets the reading and leaves the card as it is.
    pub(in crate::app) fn apply_env_check(&mut self, event: GitEvent) {
        let GitEvent::Answered { request, answers } = event else {
            self.env_cards.drop_request(event.request());
            return;
        };
        let Some(read) = self.env_cards.read(request, answers) else {
            return;
        };
        if let Some(folder) = read.folder {
            self.keep_folder(&read.session, folder);
        }
        if let Some(branch) = read.branch {
            self.remember_branch(&read.session, branch);
        }
    }

    /// What the card of `session` shows of git: its latest reading, or nothing checked.
    pub(in crate::app) fn env_live(&self, session: &SessionId) -> LiveGit {
        self.env_cards.live(session)
    }
}
