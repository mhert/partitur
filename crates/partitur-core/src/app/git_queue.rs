//! Which repositories the git requests in flight keep busy.
//!
//! The router tells this queue every request it has queued at the git port, with the
//! repositories the request changes, and every request whose answer arrived; the queue asks
//! nothing of git and returns no effects. A repository is busy while a request that changes it
//! is in flight, counted per request, so two requests in one repository keep it busy until both
//! have finished. A read-only query changes nothing, unless it holds repositories for the
//! changing work that follows its answer.
//!
//! A hold keeps repositories busy with no git request behind it: a Create or an approval holds
//! its repositories while its fresh reading waits for the answers about the worktree folders it
//! asked about when pressed. It ends when it is released, like a request that finished.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::ids::{GitOwner, Ids};
use crate::git::GitStep;
use crate::ids::GitRequestId;

#[cfg(test)]
mod tests;

/// A request in flight: the repositories it keeps busy, and whether it is a hold.
#[derive(Debug)]
struct InFlight {
    /// The repositories the request changes, or holds.
    repositories: Vec<PathBuf>,
    /// Whether no git request stands behind it.
    #[cfg_attr(not(test), expect(dead_code, reason = "only the tests list the holds"))]
    hold: bool,
}

/// The git requests in flight, by request, with the repositories each keeps busy.
#[derive(Debug, Default)]
pub(super) struct GitQueue {
    /// Every request started and not finished yet.
    in_flight: HashMap<GitRequestId, InFlight>,
    /// How many requests in flight change each repository.
    busy: HashMap<PathBuf, usize>,
}

impl GitQueue {
    /// Records that `request` was queued at the git port and keeps `repositories` busy until it
    /// has [finished](Self::finished).
    pub(super) fn started(&mut self, request: GitRequestId, repositories: Vec<PathBuf>) {
        self.track(request, repositories, false);
    }

    /// Keeps `repositories` busy, as the request it returns, until it has
    /// [finished](Self::finished); no git request is queued. The id is drawn from `ids`.
    pub(super) fn hold(&mut self, repositories: Vec<PathBuf>, ids: &mut Ids) -> GitRequestId {
        let request = ids.git(GitOwner::Hold);
        self.track(request, repositories, true);
        request
    }

    /// Ends `request` and frees its repositories; returns the repositories this request was the
    /// last to keep busy, `None` for a request this queue does not know.
    pub(super) fn finished(&mut self, request: GitRequestId) -> Option<Vec<PathBuf>> {
        let in_flight = self.in_flight.remove(&request)?;
        let mut freed = Vec::new();
        for repository in in_flight.repositories {
            let left = self
                .busy
                .get(&repository)
                .map_or(0, |count| count.saturating_sub(1));
            if left == 0 {
                self.busy.remove(&repository);
                freed.push(repository);
            } else {
                self.busy.insert(repository, left);
            }
        }
        Some(freed)
    }

    /// Whether a request in flight changes `repository`.
    pub(super) fn is_busy(&self, repository: &Path) -> bool {
        self.busy.contains_key(repository)
    }

    /// The repository each of `steps` changes, in step order.
    pub(super) fn changed_by(steps: &[GitStep]) -> Vec<PathBuf> {
        steps
            .iter()
            .map(|step| step.repository().to_path_buf())
            .collect()
    }

    /// Whether no request, and no hold, is in flight.
    #[cfg(test)]
    pub(super) fn is_idle(&self) -> bool {
        self.in_flight.is_empty()
    }

    /// The holds in flight: the requests that keep repositories busy with no git request.
    #[cfg(test)]
    pub(super) fn holds(&self) -> impl Iterator<Item = GitRequestId> + '_ {
        self.in_flight
            .iter()
            .filter(|(_, in_flight)| in_flight.hold)
            .map(|(request, _)| *request)
    }

    /// Records `request` as keeping `repositories` busy until it finishes; `hold` says whether
    /// no git request stands behind it.
    fn track(&mut self, request: GitRequestId, repositories: Vec<PathBuf>, hold: bool) {
        for repository in &repositories {
            *self.busy.entry(repository.clone()).or_default() += 1;
        }
        self.in_flight
            .insert(request, InFlight { repositories, hold });
    }
}
