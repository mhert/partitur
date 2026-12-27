//! The port Partitur reaches git through, and the vocabulary it speaks.
//!
//! [`Git`] is a synchronous command port, like [`Backend`](crate::Backend): each method queues
//! a request and returns at once. The outcome arrives later as one [`GitEvent`] that names the
//! same request, so the core never sees a future and never waits for a git process.
//!
//! A request either asks read-only [`GitQuery`]s, which all run and are answered one by one,
//! or runs [`GitStep`]s that change repositories, which run in order and stop at the first
//! failure. [`is_valid_branch_name`] checks a branch name before any step is queued; git checks
//! it again when the branch is created.
//!
//! Requests and events travel between machines. A path travels as its bare text and is read as
//! the reading machine's own, which is right for a request on the machine that runs it. The one
//! who reads an event from another machine puts its paths there with [`GitEvent::placed_on`].

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::host::NotConnected;
use crate::ids::GitRequestId;
use crate::machine_path::{Machine, MachinePath, WrongMachine, stored};
use crate::project::placed;

/// A command port to git, like [`Backend`](crate::Backend): every method queues a request and
/// returns at once; the outcome arrives later as one [`GitEvent`] naming the same `request`.
pub trait Git: Send {
    /// Queues read-only `queries`. All of them run; [`GitEvent::Answered`] carries one answer
    /// per query, in order.
    ///
    /// # Errors
    ///
    /// Returns [`GitError::Unavailable`] when the request cannot be queued.
    fn query(&self, request: GitRequestId, queries: Vec<GitQuery>) -> Result<(), GitError>;

    /// Queues `steps` that change repositories. They run in order and stop at the first
    /// failure; [`GitEvent::Ran`] says how many succeeded.
    ///
    /// # Errors
    ///
    /// Returns [`GitError::Unavailable`] when the request cannot be queued.
    fn run(&self, request: GitRequestId, steps: Vec<GitStep>) -> Result<(), GitError>;
}

/// A read-only question about a repository or worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GitQuery {
    /// The worktrees, local branches and remote branches of the repository at this path,
    /// answered with [`GitAnswer::Repo`].
    Inspect(#[serde(with = "stored")] MachinePath),
    /// Uncommitted and untracked entries in a worktree, answered with [`GitAnswer::Changes`].
    Changes(#[serde(with = "stored")] MachinePath),
    /// Uncommitted changes of tracked files in a worktree, untracked files not counted,
    /// answered with [`GitAnswer::Changes`].
    TrackedChanges(#[serde(with = "stored")] MachinePath),
    /// Whether the local branch `branch` is merged into the local branch `base`, answered
    /// with [`GitAnswer::Merged`].
    IsMerged {
        /// The repository both branches live in.
        #[serde(with = "stored")]
        repository: MachinePath,
        /// The local branch that may be merged, by its name.
        branch: String,
        /// The local branch it may be merged into, by its name.
        base: String,
    },
    /// The top folder of the worktree this path lies in, as git resolves it (absolute, with
    /// every symlink resolved), answered with [`GitAnswer::Folder`].
    Toplevel(#[serde(with = "stored")] MachinePath),
    /// The commit `HEAD` names in this worktree, answered with [`GitAnswer::Commit`].
    Head(#[serde(with = "stored")] MachinePath),
    /// The best common ancestor of the revisions `a` and `b`, answered with
    /// [`GitAnswer::Commit`].
    MergeBase {
        /// The repository or worktree to ask in.
        #[serde(with = "stored")]
        folder: MachinePath,
        /// The first revision.
        a: String,
        /// The second revision.
        b: String,
    },
    /// The commits reachable from `to` and not from `from`, oldest first, answered with
    /// [`GitAnswer::Log`].
    Log {
        /// The repository or worktree to ask in.
        #[serde(with = "stored")]
        folder: MachinePath,
        /// The revision the range starts after.
        from: String,
        /// The revision the range ends at.
        to: String,
    },
    /// What changed from `from` to `to`, answered with [`GitAnswer::Diff`]. A `from` of `None`
    /// compares with the empty tree.
    Diff {
        /// The repository or worktree to ask in.
        #[serde(with = "stored")]
        folder: MachinePath,
        /// The revision to compare with, or `None` for the empty tree.
        from: Option<String>,
        /// The revision compared.
        to: String,
    },
}

/// The answer to one [`GitQuery`], one variant per query kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GitAnswer {
    /// The answer to [`GitQuery::Inspect`].
    Repo(RepoInfo),
    /// The answer to [`GitQuery::Changes`] (how many entries are uncommitted or untracked)
    /// and to [`GitQuery::TrackedChanges`] (how many tracked files are uncommitted).
    Changes(usize),
    /// The answer to [`GitQuery::IsMerged`].
    Merged(bool),
    /// The answer to [`GitQuery::Toplevel`].
    Folder(#[serde(with = "stored")] MachinePath),
    /// The answer to [`GitQuery::Head`] and [`GitQuery::MergeBase`]: a full commit hash.
    Commit(String),
    /// The answer to [`GitQuery::Log`], oldest commit first.
    Log(Vec<CommitInfo>),
    /// The answer to [`GitQuery::Diff`].
    Diff(Diff),
}

/// The empty tree's hash, which a diff with no `from` compares with.
pub const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// One commit, as [`GitQuery::Log`] lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitInfo {
    /// The full commit hash.
    pub sha: String,
    /// The first line of the message.
    pub subject: String,
    /// The rest of the message, without surrounding blank lines.
    pub body: String,
    /// The author's name.
    pub author: String,
    /// When it was authored, in Unix seconds.
    pub time: u64,
}

/// What [`GitQuery::Diff`] learns: the changed files, in git's order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diff {
    /// The changed files.
    pub files: Vec<FileDiff>,
}

/// One changed file of a [`Diff`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    /// The path after the change (before it, for a deleted file).
    pub path: String,
    /// The path before the change, for a renamed file.
    pub old_path: Option<String>,
    /// How the file changed.
    pub status: FileStatus,
    /// Whether git calls the file binary; it then has no hunks.
    pub binary: bool,
    /// The changed regions.
    pub hunks: Vec<Hunk>,
    /// How many lines were added.
    pub added: usize,
    /// How many lines were removed.
    pub removed: usize,
}

/// How a file changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileStatus {
    /// The file is new.
    Added,
    /// The file's content changed.
    Modified,
    /// The file is gone.
    Deleted,
    /// The file moved, possibly with changes.
    Renamed,
}

/// One region of a [`FileDiff`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hunk {
    /// The `@@ … @@` line, with the function context git appends.
    pub header: String,
    /// The region's lines.
    pub lines: Vec<DiffLine>,
}

/// One line of a [`Hunk`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    /// Whether the line is context, added or removed.
    pub kind: LineKind,
    /// Its line number before the change; `None` for an added line.
    pub old: Option<u32>,
    /// Its line number after the change; `None` for a removed line.
    pub new: Option<u32>,
    /// The line's text, without its marker.
    pub text: String,
}

/// What a [`DiffLine`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LineKind {
    /// An unchanged line shown for context.
    Context,
    /// A line the change added.
    Added,
    /// A line the change removed.
    Removed,
}

/// One change to a repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GitStep {
    /// Fetches `remote` into the repository.
    Fetch {
        /// The repository to fetch into.
        #[serde(with = "stored")]
        repository: MachinePath,
        /// The remote to fetch.
        remote: String,
    },
    /// `git switch --no-track -c <branch> <start>` in the main checkout.
    CreateBranch {
        /// The repository whose main checkout switches.
        #[serde(with = "stored")]
        repository: MachinePath,
        /// The new branch.
        branch: String,
        /// The commit or full ref it starts from, such as `refs/heads/main`, so a tag of
        /// the same name cannot stand in for a branch.
        start: String,
    },
    /// `git worktree add --no-track -b <branch> <path> <start>`.
    AddWorktree {
        /// The repository the worktree belongs to.
        #[serde(with = "stored")]
        repository: MachinePath,
        /// Where the new worktree goes.
        #[serde(with = "stored")]
        path: MachinePath,
        /// The new branch checked out in it.
        branch: String,
        /// The commit or full ref it starts from, such as `refs/heads/main`, so a tag of
        /// the same name cannot stand in for a branch.
        start: String,
    },
    /// `git worktree add <path> <branch>`: a worktree for a local branch that already exists.
    /// A branch only a remote has fails as an invalid reference; it is never created.
    CheckoutWorktree {
        /// The repository the worktree belongs to.
        #[serde(with = "stored")]
        repository: MachinePath,
        /// Where the new worktree goes.
        #[serde(with = "stored")]
        path: MachinePath,
        /// The existing local branch checked out in it.
        branch: String,
    },
    /// Switches the main checkout to `head`: back to where it was, or to an existing branch.
    RestoreHead {
        /// The repository whose main checkout switches.
        #[serde(with = "stored")]
        repository: MachinePath,
        /// The branch or commit to switch to.
        head: Head,
    },
    /// Removes a worktree, with `--force`.
    RemoveWorktree {
        /// The repository the worktree belongs to.
        #[serde(with = "stored")]
        repository: MachinePath,
        /// The worktree to remove.
        #[serde(with = "stored")]
        path: MachinePath,
    },
    /// Deletes a local branch, with `-D`.
    DeleteBranch {
        /// The repository the branch lives in.
        #[serde(with = "stored")]
        repository: MachinePath,
        /// The branch to delete.
        branch: String,
    },
}

impl GitQuery {
    /// The repository, worktree or folder this query asks about.
    pub fn folder(&self) -> &MachinePath {
        match self {
            Self::Inspect(folder)
            | Self::Changes(folder)
            | Self::TrackedChanges(folder)
            | Self::Toplevel(folder)
            | Self::Head(folder)
            | Self::IsMerged {
                repository: folder, ..
            }
            | Self::MergeBase { folder, .. }
            | Self::Log { folder, .. }
            | Self::Diff { folder, .. } => folder,
        }
    }
}

impl GitAnswer {
    /// The answer with its paths on `machine`, wherever they were.
    #[must_use]
    fn placed_on(self, machine: &Machine) -> Self {
        match self {
            Self::Repo(repo) => Self::Repo(repo.placed_on(machine)),
            Self::Folder(folder) => Self::Folder(placed(&folder, machine)),
            answer @ (Self::Changes(_)
            | Self::Merged(_)
            | Self::Commit(_)
            | Self::Log(_)
            | Self::Diff(_)) => answer,
        }
    }
}

impl GitStep {
    /// The repository this step changes.
    pub fn repository(&self) -> &MachinePath {
        match self {
            Self::Fetch { repository, .. }
            | Self::CreateBranch { repository, .. }
            | Self::AddWorktree { repository, .. }
            | Self::CheckoutWorktree { repository, .. }
            | Self::RestoreHead { repository, .. }
            | Self::RemoveWorktree { repository, .. }
            | Self::DeleteBranch { repository, .. } => repository,
        }
    }

    /// Every path this step names: the repository, then the worktree when it has one.
    pub fn paths(&self) -> impl Iterator<Item = &MachinePath> {
        let worktree = match self {
            Self::AddWorktree { path, .. }
            | Self::CheckoutWorktree { path, .. }
            | Self::RemoveWorktree { path, .. } => Some(path),
            Self::Fetch { .. }
            | Self::CreateBranch { .. }
            | Self::RestoreHead { .. }
            | Self::DeleteBranch { .. } => None,
        };
        std::iter::once(self.repository()).chain(worktree)
    }
}

/// The outcome of one request queued through [`Git`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GitEvent {
    /// The answers to a [`Git::query`] request, one per query, in order.
    Answered {
        /// The request being answered.
        request: GitRequestId,
        /// One answer or error per query.
        answers: Vec<Result<GitAnswer, GitError>>,
    },
    /// The outcome of a [`Git::run`] request: `done` steps succeeded; with `Err` the step
    /// after them failed and the rest did not run.
    Ran {
        /// The request being answered.
        request: GitRequestId,
        /// How many steps succeeded.
        done: usize,
        /// Whether every step succeeded, or why the next one failed.
        result: Result<(), GitError>,
    },
}

impl GitEvent {
    /// The request this event answers.
    pub fn request(&self) -> GitRequestId {
        match self {
            Self::Answered { request, .. } | Self::Ran { request, .. } => *request,
        }
    }

    /// The event with every path in its answers and errors on `machine`, wherever it was, as
    /// for an event read from that machine.
    #[must_use]
    pub fn placed_on(self, machine: &Machine) -> Self {
        match self {
            Self::Answered { request, answers } => Self::Answered {
                request,
                answers: answers
                    .into_iter()
                    .map(|answer| match answer {
                        Ok(answer) => Ok(answer.placed_on(machine)),
                        Err(error) => Err(error.placed_on(machine)),
                    })
                    .collect(),
            },
            Self::Ran {
                request,
                done,
                result,
            } => Self::Ran {
                request,
                done,
                result: result.map_err(|error| error.placed_on(machine)),
            },
        }
    }
}

/// Why a git request could not be queued, or a query or step failed.
#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
#[non_exhaustive]
pub enum GitError {
    /// The git port is not running or cannot take requests.
    #[error("git is unavailable: {0}")]
    Unavailable(String),
    /// The git process could not be started.
    #[error("cannot run git: {0}")]
    Spawn(String),
    /// Git ran and reported a failure.
    #[error("git {command} failed: {stderr}")]
    Failed {
        /// The git subcommand that failed.
        command: String,
        /// What git wrote to its error output.
        stderr: String,
    },
    /// Git ran too long and was stopped.
    #[error("git {command} took longer than {seconds} s and was stopped")]
    TimedOut {
        /// The git subcommand that was stopped.
        command: String,
        /// How long it was allowed to run.
        seconds: u64,
    },
    /// Git was not run, because a revision, branch, remote or path it was to be given starts
    /// with `-`, which git would read as an option instead.
    #[error("git {command} was not run: {value:?} would be read as an option")]
    Rejected {
        /// The git subcommand that was not run.
        command: String,
        /// The value that looks like an option.
        value: String,
    },
    /// Git was not run, because a path is on another machine than the port's git.
    #[error(transparent)]
    WrongMachine(#[from] WrongMachine),
    /// Git was not run, because a path is on a host that is not connected.
    #[error(transparent)]
    NotConnected(#[from] NotConnected),
    /// Git was not run, because the installed git is older than the commands need.
    #[error("git {found} is too old: Partitur needs git {minimum} or newer")]
    TooOld {
        /// The version of the installed git.
        found: String,
        /// The oldest version whose commands work.
        minimum: String,
    },
}

impl GitError {
    /// The error with its path, if it names one, on `machine`.
    #[must_use]
    fn placed_on(self, machine: &Machine) -> Self {
        match self {
            Self::WrongMachine(wrong) => Self::WrongMachine(wrong.placed_on(machine)),
            error @ (Self::Unavailable(_)
            | Self::Spawn(_)
            | Self::Failed {
                command: _,
                stderr: _,
            }
            | Self::TimedOut {
                command: _,
                seconds: _,
            }
            | Self::Rejected {
                command: _,
                value: _,
            }
            | Self::NotConnected(_)
            | Self::TooOld {
                found: _,
                minimum: _,
            }) => error,
        }
    }
}

/// What [`GitQuery::Inspect`] learns about a repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoInfo {
    /// Every worktree; the first one is the main checkout.
    pub worktrees: Vec<WorktreeInfo>,
    /// The local branches.
    pub branches: Vec<LocalBranch>,
    /// The remote-tracking branches, such as `origin/main`.
    pub remote_branches: Vec<String>,
}

/// One worktree of a repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeInfo {
    /// Where the worktree is.
    #[serde(with = "stored")]
    pub path: MachinePath,
    /// What it has checked out.
    pub head: Head,
    /// Whether git considers it prunable, as when its folder is gone.
    pub prunable: bool,
}

/// What a worktree has checked out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Head {
    /// A local branch, by name.
    Branch(String),
    /// A detached commit.
    Detached(String),
}

/// One local branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalBranch {
    /// The branch name.
    pub name: String,
    /// The remote its upstream lives on, if it has one.
    pub upstream_remote: Option<String>,
}

impl RepoInfo {
    /// The repository with its worktrees on `machine`, wherever they were.
    #[must_use]
    fn placed_on(self, machine: &Machine) -> Self {
        let Self {
            worktrees,
            branches,
            remote_branches,
        } = self;
        let worktrees = worktrees
            .into_iter()
            .map(|worktree| {
                let WorktreeInfo {
                    path,
                    head,
                    prunable,
                } = worktree;
                WorktreeInfo {
                    path: placed(&path, machine),
                    head,
                    prunable,
                }
            })
            .collect();
        Self {
            worktrees,
            branches,
            remote_branches,
        }
    }

    /// What the main checkout has checked out.
    pub fn head(&self) -> Option<&Head> {
        self.worktrees.first().map(|worktree| &worktree.head)
    }

    /// The branch the main checkout has checked out, `None` when its head is detached.
    pub fn current_branch(&self) -> Option<&str> {
        match self.head() {
            Some(Head::Branch(name)) => Some(name),
            _ => None,
        }
    }

    /// The names of the local branches, sorted.
    pub fn branch_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .branches
            .iter()
            .map(|branch| branch.name.clone())
            .collect();
        names.sort();
        names
    }

    /// Whether a local branch named `name` exists.
    pub fn has_branch(&self, name: &str) -> bool {
        self.branches.iter().any(|branch| branch.name == name)
    }

    /// The remote to fetch before starting from `base`: the upstream remote of `base`, else
    /// `origin`, when `<remote>/<base>` is a remote branch.
    pub fn fetch_remote(&self, base: &str) -> Option<&str> {
        let remote = self
            .branches
            .iter()
            .find(|branch| branch.name == base)
            .and_then(|branch| branch.upstream_remote.as_deref())
            .unwrap_or("origin");
        let wanted = format!("{remote}/{base}");
        self.remote_branches.contains(&wanted).then_some(remote)
    }

    /// The worktree (other than a prunable one) that has `branch` checked out.
    pub fn checked_out_at(&self, branch: &str) -> Option<&MachinePath> {
        self.worktrees
            .iter()
            .find(|worktree| {
                !worktree.prunable && matches!(&worktree.head, Head::Branch(name) if name == branch)
            })
            .map(|worktree| &worktree.path)
    }
}

/// Whether git accepts `name` as a branch name, by the rules of
/// `git check-ref-format --branch`.
///
/// A valid name is not empty, does not start with `-`, and is neither `@` nor `HEAD`. It holds
/// no `..`, no `@{`, no space, control character or any of `\ ~ ^ : ? * [`, and does not end
/// with `.`. Split at `/`, every part is non-empty, does not start with `.` and does not end
/// with `.lock`, compared case-sensitively as git does.
///
/// # Examples
///
/// ```
/// use partitur_core::is_valid_branch_name;
///
/// assert!(is_valid_branch_name("feat/login-retry"));
/// assert!(!is_valid_branch_name("feat..login"));
/// ```
pub fn is_valid_branch_name(name: &str) -> bool {
    !name.starts_with('-')
        && name != "@"
        && name != "HEAD"
        && !name.ends_with('.')
        && !name.contains("..")
        && !name.contains("@{")
        && !name.contains(|c: char| c.is_ascii_control() || "\\ ~^:?*[".contains(c))
        && name.split('/').all(|part| {
            !part.is_empty() && !part.starts_with('.') && part.strip_suffix(".lock").is_none()
        })
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use super::*;

    use crate::machine_path::Machine;
    use crate::testing::{at, at_host};

    fn branch(name: &str, upstream: Option<&str>) -> LocalBranch {
        LocalBranch {
            name: name.into(),
            upstream_remote: upstream.map(Into::into),
        }
    }

    fn worktree(path: &str, branch: &str, prunable: bool) -> WorktreeInfo {
        WorktreeInfo {
            path: at(path),
            head: Head::Branch(branch.into()),
            prunable,
        }
    }

    #[test]
    fn branch_names_follow_gits_rules() {
        for ok in ["feat/login-retry", "fix_1.2", "ümlaut", "a/b/c", "v1@2"] {
            assert!(is_valid_branch_name(ok), "{ok}");
        }
        for bad in [
            "",
            "-x",
            "@",
            "HEAD",
            "a..b",
            "a@{b",
            "a//b",
            "a\\b",
            "a b",
            "a~b",
            "a^b",
            "a:b",
            "a?b",
            "a*b",
            "a[b",
            "a\u{7}b",
            "a\u{7f}b",
            "/a",
            "a/",
            "a.",
            ".a",
            "a/.b",
            "a.lock",
            "a/b.lock/c",
        ] {
            assert!(!is_valid_branch_name(bad), "{bad}");
        }
    }

    #[test]
    fn the_fetch_remote_is_the_upstream_else_origin_and_needs_a_remote_branch() {
        let info = RepoInfo {
            worktrees: vec![worktree("/r", "main", false)],
            branches: vec![
                branch("main", Some("up")),
                branch("dev", None),
                branch("topic", None),
            ],
            remote_branches: vec!["up/main".into(), "origin/dev".into()],
        };
        let origin_only = RepoInfo {
            remote_branches: vec!["origin/main".into()],
            ..info.clone()
        };

        assert_eq!(info.fetch_remote("main"), Some("up"));
        assert_eq!(info.fetch_remote("dev"), Some("origin"));
        assert_eq!(info.fetch_remote("topic"), None);
        assert_eq!(origin_only.fetch_remote("main"), None);
    }

    #[test]
    fn checked_out_at_skips_prunable_worktrees() {
        let info = RepoInfo {
            worktrees: vec![
                worktree("/r", "main", false),
                worktree("/gone", "x", true),
                worktree("/wt/y", "y", false),
            ],
            branches: vec![branch("main", None), branch("x", None), branch("y", None)],
            remote_branches: Vec::new(),
        };

        assert_eq!(info.checked_out_at("x"), None);
        assert_eq!(info.checked_out_at("y"), Some(&at("/wt/y")));
        assert_eq!(info.checked_out_at("main"), Some(&at("/r")));
        assert_eq!(info.checked_out_at("none"), None);
    }

    #[test]
    fn the_main_checkout_names_the_head_and_the_current_branch() {
        let mut info = RepoInfo {
            worktrees: vec![worktree("/r", "main", false), worktree("/wt", "x", false)],
            branches: vec![branch("main", None), branch("b", None), branch("a", None)],
            remote_branches: Vec::new(),
        };

        assert_eq!(info.head(), Some(&Head::Branch("main".into())));
        assert_eq!(info.current_branch(), Some("main"));
        assert_eq!(info.branch_names(), ["a", "b", "main"]);
        assert!(info.has_branch("b"));
        assert!(!info.has_branch("x"));

        info.worktrees[0].head = Head::Detached("abc123".into());
        assert_eq!(info.head(), Some(&Head::Detached("abc123".into())));
        assert_eq!(info.current_branch(), None);

        info.worktrees.clear();
        assert_eq!(info.head(), None);
        assert_eq!(info.current_branch(), None);
    }

    #[test]
    fn a_git_event_names_its_request() {
        let answered = GitEvent::Answered {
            request: GitRequestId(3),
            answers: vec![Ok(GitAnswer::Merged(true))],
        };
        let ran = GitEvent::Ran {
            request: GitRequestId(4),
            done: 0,
            result: Ok(()),
        };

        assert_eq!(answered.request(), GitRequestId(3));
        assert_eq!(ran.request(), GitRequestId(4));
    }

    #[test]
    fn a_step_names_its_repository() {
        let steps = [
            GitStep::Fetch {
                repository: at("/1"),
                remote: "origin".into(),
            },
            GitStep::CreateBranch {
                repository: at("/2"),
                branch: "b".into(),
                start: "main".into(),
            },
            GitStep::AddWorktree {
                repository: at("/3"),
                path: at("/wt"),
                branch: "b".into(),
                start: "main".into(),
            },
            GitStep::CheckoutWorktree {
                repository: at("/4"),
                path: at("/wt"),
                branch: "b".into(),
            },
            GitStep::RestoreHead {
                repository: at("/5"),
                head: Head::Branch("main".into()),
            },
            GitStep::RemoveWorktree {
                repository: at("/6"),
                path: at("/wt"),
            },
            GitStep::DeleteBranch {
                repository: at("/7"),
                branch: "b".into(),
            },
        ];

        let repositories: Vec<MachinePath> =
            steps.iter().map(|step| step.repository().clone()).collect();

        assert_eq!(
            repositories,
            ["/1", "/2", "/3", "/4", "/5", "/6", "/7"].map(at)
        );
    }

    #[test]
    fn git_errors_describe_what_failed() {
        assert_eq!(
            GitError::Unavailable("stopped".into()).to_string(),
            "git is unavailable: stopped"
        );
        assert_eq!(
            GitError::Spawn("not found".into()).to_string(),
            "cannot run git: not found"
        );
        assert_eq!(
            GitError::Failed {
                command: "fetch".into(),
                stderr: "no remote".into()
            }
            .to_string(),
            "git fetch failed: no remote"
        );
        assert_eq!(
            GitError::TimedOut {
                command: "fetch".into(),
                seconds: 30
            }
            .to_string(),
            "git fetch took longer than 30 s and was stopped"
        );
    }

    /// Makes a path from its text, on this computer or on a host.
    type Place = fn(&str) -> MachinePath;

    fn repo(place: Place) -> RepoInfo {
        RepoInfo {
            worktrees: vec![
                WorktreeInfo {
                    path: place("/w/r"),
                    head: Head::Branch("main".into()),
                    prunable: false,
                },
                WorktreeInfo {
                    path: place("/w/r-wt/x"),
                    head: Head::Detached("abc".into()),
                    prunable: true,
                },
            ],
            branches: vec![branch("main", Some("origin"))],
            remote_branches: vec!["origin/main".into()],
        }
    }

    fn diff() -> Diff {
        Diff {
            files: vec![FileDiff {
                path: "src/b.rs".into(),
                old_path: Some("src/a.rs".into()),
                status: FileStatus::Renamed,
                binary: false,
                hunks: vec![Hunk {
                    header: "@@ -1 +1 @@".into(),
                    lines: vec![DiffLine {
                        kind: LineKind::Added,
                        old: None,
                        new: Some(1),
                        text: "new".into(),
                    }],
                }],
                added: 1,
                removed: 0,
            }],
        }
    }

    /// One answer of each kind, its paths made by `place`. Each kind names the next in an
    /// exhaustive `match`, so a new one does not compile until it is listed.
    fn every_answer(place: Place) -> Vec<GitAnswer> {
        std::iter::successors(Some(GitAnswer::Repo(repo(place))), |answer| match answer {
            GitAnswer::Repo(_) => Some(GitAnswer::Changes(2)),
            GitAnswer::Changes(_) => Some(GitAnswer::Merged(true)),
            GitAnswer::Merged(_) => Some(GitAnswer::Folder(place("/w/r"))),
            GitAnswer::Folder(_) => Some(GitAnswer::Commit("abc".into())),
            GitAnswer::Commit(_) => Some(GitAnswer::Log(vec![CommitInfo {
                sha: "abc".into(),
                subject: "subject".into(),
                body: "body".into(),
                author: "me".into(),
                time: 7,
            }])),
            GitAnswer::Log(_) => Some(GitAnswer::Diff(diff())),
            GitAnswer::Diff(_) => None,
        })
        .collect()
    }

    /// One error of each kind, as [`every_answer`] lists the answers.
    fn every_error(place: Place) -> Vec<GitError> {
        std::iter::successors(
            Some(GitError::Unavailable("gone".into())),
            |error| match error {
                GitError::Unavailable(_) => Some(GitError::Spawn("no git".into())),
                GitError::Spawn(_) => Some(GitError::Failed {
                    command: "fetch".into(),
                    stderr: "no remote".into(),
                }),
                GitError::Failed { .. } => Some(GitError::TimedOut {
                    command: "fetch".into(),
                    seconds: 30,
                }),
                GitError::TimedOut { .. } => Some(GitError::Rejected {
                    command: "log".into(),
                    value: "-x".into(),
                }),
                GitError::Rejected { .. } => Some(GitError::WrongMachine(WrongMachine {
                    path: place("/w/r"),
                    asked: Machine::Host(crate::testing::host("mac")),
                })),
                GitError::WrongMachine(_) => Some(GitError::NotConnected(NotConnected(
                    crate::testing::host("mac"),
                ))),
                GitError::NotConnected(_) => Some(GitError::TooOld {
                    found: "2.0".into(),
                    minimum: "2.30".into(),
                }),
                GitError::TooOld { .. } => None,
            },
        )
        .collect()
    }

    /// Events that hold every answer and error, as an answer and as a failed step.
    fn every_event(place: Place) -> Vec<GitEvent> {
        let answers = every_answer(place)
            .into_iter()
            .map(Ok)
            .chain(every_error(place).into_iter().map(Err))
            .collect();
        let ran = |done, result| GitEvent::Ran {
            request: GitRequestId(2),
            done,
            result,
        };
        let mut events = vec![
            GitEvent::Answered {
                request: GitRequestId(1),
                answers,
            },
            ran(1, Ok(())),
        ];
        events.extend(
            every_error(place)
                .into_iter()
                .map(|error| ran(0, Err(error))),
        );
        events
    }

    #[test]
    fn every_git_event_survives_the_wire() {
        let the_host = Machine::Host(crate::testing::host("host"));

        let sent = serde_json::to_string(&every_event(|path| at(path))).unwrap();
        let read: Vec<GitEvent> = serde_json::from_str(&sent).unwrap();
        let placed: Vec<GitEvent> = read
            .into_iter()
            .map(|event| event.placed_on(&the_host))
            .collect();

        assert_eq!(placed, every_event(|path| at_host("host", path)));
    }

    /// One query of each kind, listed as [`every_answer`] lists the answers.
    fn every_query() -> Vec<GitQuery> {
        std::iter::successors(Some(GitQuery::Inspect(at("/1"))), |query| match query {
            GitQuery::Inspect(_) => Some(GitQuery::Changes(at("/2"))),
            GitQuery::Changes(_) => Some(GitQuery::TrackedChanges(at("/3"))),
            GitQuery::TrackedChanges(_) => Some(GitQuery::IsMerged {
                repository: at("/4"),
                branch: "b".into(),
                base: "main".into(),
            }),
            GitQuery::IsMerged { .. } => Some(GitQuery::Toplevel(at("/5"))),
            GitQuery::Toplevel(_) => Some(GitQuery::Head(at("/6"))),
            GitQuery::Head(_) => Some(GitQuery::MergeBase {
                folder: at("/7"),
                a: "a".into(),
                b: "b".into(),
            }),
            GitQuery::MergeBase { .. } => Some(GitQuery::Log {
                folder: at("/8"),
                from: "a".into(),
                to: "b".into(),
            }),
            GitQuery::Log { .. } => Some(GitQuery::Diff {
                folder: at("/9"),
                from: None,
                to: "b".into(),
            }),
            GitQuery::Diff { .. } => None,
        })
        .collect()
    }

    /// One step of each kind, listed as [`every_answer`] lists the answers.
    fn every_step() -> Vec<GitStep> {
        let first = GitStep::Fetch {
            repository: at("/1"),
            remote: "origin".into(),
        };
        std::iter::successors(Some(first), |step| match step {
            GitStep::Fetch { .. } => Some(GitStep::CreateBranch {
                repository: at("/2"),
                branch: "b".into(),
                start: "main".into(),
            }),
            GitStep::CreateBranch { .. } => Some(GitStep::AddWorktree {
                repository: at("/3"),
                path: at("/wt/3"),
                branch: "b".into(),
                start: "main".into(),
            }),
            GitStep::AddWorktree { .. } => Some(GitStep::CheckoutWorktree {
                repository: at("/4"),
                path: at("/wt/4"),
                branch: "b".into(),
            }),
            GitStep::CheckoutWorktree { .. } => Some(GitStep::RestoreHead {
                repository: at("/5"),
                head: Head::Detached("abc".into()),
            }),
            GitStep::RestoreHead { .. } => Some(GitStep::RemoveWorktree {
                repository: at("/6"),
                path: at("/wt/6"),
            }),
            GitStep::RemoveWorktree { .. } => Some(GitStep::DeleteBranch {
                repository: at("/7"),
                branch: "b".into(),
            }),
            GitStep::DeleteBranch { .. } => None,
        })
        .collect()
    }

    #[test]
    fn every_request_survives_the_wire() {
        let queries = every_query();
        let steps = every_step();

        let sent = serde_json::to_string(&(GitRequestId(3), &queries, &steps)).unwrap();
        let read: (GitRequestId, Vec<GitQuery>, Vec<GitStep>) =
            serde_json::from_str(&sent).unwrap();

        assert_eq!(read, (GitRequestId(3), queries, steps));
    }

    #[test]
    fn a_request_names_all_its_paths() {
        let paths: Vec<Vec<MachinePath>> = every_step()
            .iter()
            .map(|step| step.paths().cloned().collect())
            .collect();

        let expected: [&[&str]; 7] = [
            &["/1"],
            &["/2"],
            &["/3", "/wt/3"],
            &["/4", "/wt/4"],
            &["/5"],
            &["/6", "/wt/6"],
            &["/7"],
        ];
        assert_eq!(
            paths,
            expected.map(|paths| paths.iter().map(at).collect::<Vec<_>>())
        );
    }
}
