//! The blocking runner that answers one query or runs one step with the `git` command line.
//!
//! Every git process runs as `git -C <folder> …` with no input and with
//! `GIT_TERMINAL_PROMPT=0`, so it can never wait for a password, and with
//! `GIT_OPTIONAL_LOCKS=0`, so a reading such as `status` never holds the index lock an agent's
//! own git command in the same folder may need. A process that exits with a
//! non-zero status is reported as [`GitError::Failed`] with its subcommand and its trimmed
//! error output, and one that cannot be started as [`GitError::Spawn`]. A fetch, the only
//! command that talks to another machine, is stopped once it runs longer than the fetch limit,
//! and every command a query runs once it runs longer than the read limit, so a git that hangs
//! on a dead mount or a lock never leaves a reading waiting. A step that changes a repository
//! other than by fetching gets the far longer step limit: stopping it halfway could leave the
//! repository half changed, but a hook that never returns would otherwise hold the repository's
//! lock for good. A stopped command is reported as [`GitError::TimedOut`]. Every git process
//! starts in a process group of its own, so stopping one also stops every process it started,
//! such as the ssh of a fetch.
//!
//! The variables that point git at a repository other than the one `-C` names, such as
//! `GIT_DIR` set by a git hook Partitur was started from, are removed from every process's
//! environment, so a command can never act on another repository than the one it names.
//!
//! What git prints is parsed, so it must not depend on who runs it: every process runs with
//! `LC_ALL=C` and with the settings of [`PINNED`] given as `-c` options, which win over the
//! user's and the repository's configuration, and a diff also names its context, algorithm
//! and submodule format itself.
//!
//! The commands need git [`MIN_VERSION`] or newer (`worktree list -z`). The runner asks
//! `git version` before its first command and, once it knows the answer, not again: an older
//! git is refused with [`GitError::TooOld`] before any command runs. A git whose version
//! cannot be told is let through.
//!
//! The process environment the runner was given is added to every git process's inherited
//! environment, after waiting until it is known; the runner's own variables are added after it
//! and win.
//!
//! Git runs on this computer, so a path that is on another machine is refused with
//! [`GitError::WrongMachine`] before any git process starts.
//!
//! A revision, branch, remote or path the port hands over is never put where git could read it
//! as an option: a value that starts with `-` is refused with [`GitError::Rejected`] before any
//! git process starts. Such values may come from stored session state, so this is checked here,
//! for every query and step, and not left to the callers.
//!
//! The runner blocks while git runs, so it is used only on the port's request threads.

use std::ffi::OsStr;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use partitur_core::{
    EMPTY_TREE, GitAnswer, GitError, GitQuery, GitStep, Head, Machine, MachinePath, RepoInfo,
    WrongMachine,
};
use partitur_process::{ProcessEnv, kill_tree, no_window, own_group};

use crate::porcelain::{
    parse_branches, parse_diff, parse_log, parse_remote_branches, parse_worktrees,
};

/// How often a command with a limit is checked for having exited.
const POLL: Duration = Duration::from_millis(20);

/// The arguments of `worktree list` that list every worktree for [`parse_worktrees`].
const WORKTREES: [&str; 2] = ["--porcelain", "-z"];

/// The arguments of `for-each-ref` that list the local branches for [`parse_branches`].
const BRANCHES: [&str; 2] = ["--format=%(refname)%00%(upstream:remotename)", "refs/heads"];

/// The arguments of `for-each-ref` that list the remote branches for
/// [`parse_remote_branches`].
const REMOTE_BRANCHES: [&str; 2] = ["--format=%(refname)", "refs/remotes"];

/// The settings every git process is given as `-c` options, so that neither the user's nor
/// the repository's configuration changes what the parsers read: no signature check in a log,
/// no color, and commit messages in UTF-8.
pub(crate) const PINNED: [&str; 3] = [
    "log.showSignature=false",
    "color.ui=false",
    "i18n.logOutputEncoding=UTF-8",
];

/// The oldest git the runner's commands work with, as major and minor version: `worktree list
/// -z` came with 2.36, `switch` with 2.23.
pub(crate) const MIN_VERSION: (u32, u32) = (2, 36);

/// The major and minor version in what `git version` prints, such as `git version 2.43.0`,
/// `git version 2.39.3 (Apple Git-146)` or `git version 2.45.1.windows.1`; `None` when the
/// text is not of that form.
pub(crate) fn parse_version(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.trim().strip_prefix("git version ")?.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?;
    let digits = minor
        .find(|letter: char| !letter.is_ascii_digit())
        .unwrap_or(minor.len());
    Some((major, minor.get(..digits)?.parse().ok()?))
}

/// The variables that would make git act on another repository, index or object store than
/// the one found from `-C`.
const REPOSITORY_ENV: [&str; 8] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_CEILING_DIRECTORIES",
];

/// Runs git commands for the port.
#[derive(Debug, Clone)]
pub(crate) struct Runner {
    /// The git program.
    pub(crate) program: String,
    /// The process environment added to every git process's inherited one; a git process
    /// waits for it to be known before it starts.
    pub(crate) base: ProcessEnv,
    /// Variables added to every git process's environment.
    pub(crate) env: Vec<(String, String)>,
    /// How long a fetch may run before it is stopped.
    pub(crate) fetch_limit: Duration,
    /// How long one command of a query may run before it is stopped.
    pub(crate) read_limit: Duration,
    /// How long a command that changes a repository other than by fetching may run before it
    /// is stopped.
    pub(crate) step_limit: Duration,
    /// The version of the git program, once `git version` told it.
    pub(crate) version: Arc<OnceLock<(u32, u32)>>,
}

impl Runner {
    /// Refuses a git older than [`MIN_VERSION`]. The version is asked for once; a git that
    /// does not tell it, or cannot be started, is let through, so the command itself reports
    /// what is wrong, and is asked again the next time.
    ///
    /// # Errors
    ///
    /// Returns [`GitError::TooOld`] naming the version found and the oldest that works.
    fn check_version(&self) -> Result<(), GitError> {
        let found = if let Some(found) = self.version.get() {
            *found
        } else {
            let told = self
                .within(Path::new("."), "version", &[], self.read_limit)
                .ok()
                .filter(|output| output.status.success())
                .and_then(|output| parse_version(&String::from_utf8_lossy(&output.stdout)));
            let Some(found) = told else {
                return Ok(());
            };
            *self.version.get_or_init(|| found)
        };
        if found < MIN_VERSION {
            return Err(GitError::TooOld {
                found: format!("{}.{}", found.0, found.1),
                minimum: format!("{}.{}", MIN_VERSION.0, MIN_VERSION.1),
            });
        }
        Ok(())
    }

    /// Answers `query`.
    pub(crate) fn query(&self, query: &GitQuery) -> Result<GitAnswer, GitError> {
        match query {
            GitQuery::IsMerged { branch, base, .. } => plain("merge-base", [branch, base])?,
            GitQuery::MergeBase { a, b, .. } => plain("merge-base", [a, b])?,
            GitQuery::Log { from, to, .. } => plain("log", [from, to])?,
            GitQuery::Diff { from, to, .. } => plain("diff", from.iter().chain([to]))?,
            GitQuery::Inspect(_)
            | GitQuery::Changes(_)
            | GitQuery::TrackedChanges(_)
            | GitQuery::Toplevel(_)
            | GitQuery::Head(_) => {}
        }
        let folder = here(query.folder())?;
        self.check_version()?;
        match query {
            GitQuery::Inspect(_) => self.inspect(folder).map(GitAnswer::Repo),
            GitQuery::Changes(_) => self.changes(folder, "--untracked-files=all"),
            GitQuery::TrackedChanges(_) => self.changes(folder, "--untracked-files=no"),
            GitQuery::IsMerged { branch, base, .. } => {
                // Full refs, so a tag named like either branch never answers for it.
                let (branch, base) = (format!("refs/heads/{branch}"), format!("refs/heads/{base}"));
                let args = ["--is-ancestor", &branch, &base].map(OsStr::new);
                let output = self.within(folder, "merge-base", &args, self.read_limit)?;
                match output.status.code() {
                    Some(0) => Ok(GitAnswer::Merged(true)),
                    Some(1) => Ok(GitAnswer::Merged(false)),
                    _ => Err(failed("merge-base", &output)),
                }
            }
            GitQuery::Toplevel(_) => {
                let top = self.read_text(folder, "rev-parse", &[OsStr::new("--show-toplevel")])?;
                Ok(GitAnswer::Folder(MachinePath::local(
                    top.trim_end_matches(['\n', '\r']),
                )))
            }
            GitQuery::Head(_) => {
                let head = self.read_text(folder, "rev-parse", &[OsStr::new("HEAD")])?;
                Ok(GitAnswer::Commit(head.trim().to_owned()))
            }
            GitQuery::MergeBase { a, b, .. } => {
                let base = self.read_text(folder, "merge-base", &[a, b].map(OsStr::new))?;
                Ok(GitAnswer::Commit(base.trim().to_owned()))
            }
            GitQuery::Log { from, to, .. } => {
                let range = format!("{from}..{to}");
                let args = [
                    "--reverse",
                    "--format=%H%x1f%s%x1f%an%x1f%at%x1f%b%x1e",
                    &range,
                ]
                .map(OsStr::new);
                let log = self.read_text(folder, "log", &args)?;
                Ok(GitAnswer::Log(parse_log(&log)))
            }
            GitQuery::Diff { from, to, .. } => {
                let from = from.as_deref().unwrap_or(EMPTY_TREE);
                // The prefixes, textconv, context, algorithm and submodule format are pinned so
                // the user's diff configuration cannot change what the parser reads.
                let args = [
                    "-M",
                    "--no-color",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-relative",
                    "--unified=3",
                    "--inter-hunk-context=0",
                    "--diff-algorithm=myers",
                    "--submodule=short",
                    "--src-prefix=a/",
                    "--dst-prefix=b/",
                    from,
                    to,
                ]
                .map(OsStr::new);
                let diff = self.read_text(folder, "diff", &args)?;
                Ok(GitAnswer::Diff(parse_diff(&diff)))
            }
        }
    }

    /// Runs `step`.
    pub(crate) fn step(&self, step: &GitStep) -> Result<(), GitError> {
        let repository = here(step.repository())?;
        match step {
            GitStep::Fetch { remote, .. } => plain("fetch", [remote])?,
            GitStep::CreateBranch { branch, start, .. } => plain("switch", [branch, start])?,
            GitStep::AddWorktree {
                path,
                branch,
                start,
                ..
            } => {
                plain("worktree add", [branch, start])?;
                plain_path("worktree add", here(path)?)?;
            }
            GitStep::CheckoutWorktree { path, branch, .. } => {
                plain("worktree add", [branch])?;
                plain_path("worktree add", here(path)?)?;
            }
            GitStep::RestoreHead { head, .. } => match head {
                Head::Branch(name) | Head::Detached(name) => plain("switch", [name])?,
            },
            GitStep::RemoveWorktree { path, .. } => plain_path("worktree remove", here(path)?)?,
            GitStep::DeleteBranch { branch, .. } => plain("branch", [branch])?,
        }
        self.check_version()?;
        match step {
            GitStep::Fetch { remote, .. } => self.fetch(repository, remote),
            GitStep::CreateBranch { branch, start, .. } => {
                let args = ["--no-track", "-c", branch, start].map(OsStr::new);
                self.text(repository, "switch", &args).map(drop)
            }
            GitStep::AddWorktree {
                path,
                branch,
                start,
                ..
            } => {
                let args = [
                    OsStr::new("--no-track"),
                    OsStr::new("-b"),
                    OsStr::new(branch),
                    here(path)?.as_os_str(),
                    OsStr::new(start),
                ];
                self.text(repository, "worktree add", &args).map(drop)
            }
            GitStep::CheckoutWorktree { path, branch, .. } => {
                // `worktree add` would create a missing branch from a remote namesake, tracking
                // it, instead of failing; and it has no `--no-guess`.
                let local = format!("refs/heads/{branch}");
                let verify = ["--verify", "--quiet", &local].map(OsStr::new);
                let found = self.within(repository, "rev-parse", &verify, self.read_limit)?;
                if !found.status.success() {
                    return Err(GitError::Failed {
                        command: "worktree add".into(),
                        stderr: format!("invalid reference: {branch}"),
                    });
                }
                let args = [here(path)?.as_os_str(), OsStr::new(branch)];
                self.text(repository, "worktree add", &args).map(drop)
            }
            GitStep::RestoreHead { head, .. } => {
                let args = match head {
                    // Without `--no-guess`, a missing branch with a remote namesake would be
                    // created, tracking the remote, instead of failing.
                    Head::Branch(name) => vec![OsStr::new("--no-guess"), OsStr::new(name)],
                    Head::Detached(commit) => vec![OsStr::new("--detach"), OsStr::new(commit)],
                };
                self.text(repository, "switch", &args).map(drop)
            }
            GitStep::RemoveWorktree { path, .. } => {
                let args = [OsStr::new("--force"), here(path)?.as_os_str()];
                self.text(repository, "worktree remove", &args).map(drop)
            }
            GitStep::DeleteBranch { branch, .. } => {
                let args = ["-D", branch].map(OsStr::new);
                self.text(repository, "branch", &args).map(drop)
            }
        }
    }

    /// How many entries `git status` lists in `worktree`, `untracked` saying whether
    /// untracked files count (`--untracked-files=all`) or not (`--untracked-files=no`).
    fn changes(&self, worktree: &Path, untracked: &str) -> Result<GitAnswer, GitError> {
        let status = self.read_text(
            worktree,
            "status",
            &["--porcelain=v1", untracked].map(OsStr::new),
        )?;
        Ok(GitAnswer::Changes(
            status.lines().filter(|line| !line.is_empty()).count(),
        ))
    }

    fn inspect(&self, repository: &Path) -> Result<RepoInfo, GitError> {
        let worktrees = self.read_text(repository, "worktree list", &WORKTREES.map(OsStr::new))?;
        let branches = self.read_text(repository, "for-each-ref", &BRANCHES.map(OsStr::new))?;
        let remotes =
            self.read_text(repository, "for-each-ref", &REMOTE_BRANCHES.map(OsStr::new))?;
        Ok(RepoInfo {
            worktrees: parse_worktrees(&worktrees),
            branches: parse_branches(&branches),
            remote_branches: parse_remote_branches(&remotes),
        })
    }

    /// Fetches `remote` into `repository`, stopping git once it runs past the fetch limit.
    fn fetch(&self, repository: &Path, remote: &str) -> Result<(), GitError> {
        let args = ["--quiet", remote].map(OsStr::new);
        checked(
            "fetch",
            self.within(repository, "fetch", &args, self.fetch_limit)?,
        )
        .map(drop)
    }

    /// Runs `git -C <dir> <command> <args>` to its end, whatever its exit status, unless it
    /// runs longer than `limit`: then git is stopped and [`GitError::TimedOut`] returned. Its
    /// output is read while it runs, so a long one never stalls it.
    fn within(
        &self,
        dir: &Path,
        command: &str,
        args: &[&OsStr],
        limit: Duration,
    ) -> Result<Output, GitError> {
        let spawn_error = |error: std::io::Error| GitError::Spawn(error.to_string());
        let mut child = self
            .command(dir, command, args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(spawn_error)?;
        let stdout = drain(child.stdout.take());
        let stderr = drain(child.stderr.take());
        let started = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().map_err(spawn_error)? {
                break status;
            }
            let left = limit.saturating_sub(started.elapsed());
            if left.is_zero() {
                // Git's own children, such as the ssh of a fetch or a hook, are stopped with it.
                if let Err(error) = kill_tree(&mut child) {
                    tracing::warn!(%error, command, "a git that ran too long may not have ended");
                }
                return Err(GitError::TimedOut {
                    command: command.into(),
                    seconds: limit.as_secs(),
                });
            }
            std::thread::sleep(POLL.min(left));
        };
        Ok(Output {
            status,
            stdout: stdout.join().unwrap_or_default(),
            stderr: stderr.join().unwrap_or_default(),
        })
    }

    /// Runs `git -C <dir> <command> <args>` for a query and returns its output when it
    /// succeeds within the read limit.
    fn read_text(&self, dir: &Path, command: &str, args: &[&OsStr]) -> Result<String, GitError> {
        let output = checked(command, self.within(dir, command, args, self.read_limit)?)?;
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// Runs `git -C <dir> <command> <args>` for a step that changes the repository and
    /// returns its output when it succeeds within the step limit.
    fn text(&self, dir: &Path, command: &str, args: &[&OsStr]) -> Result<String, GitError> {
        let output = checked(command, self.within(dir, command, args, self.step_limit)?)?;
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// The git process for `git -C <dir> <command> <args>`; `command` holds the subcommand's
    /// words separated by spaces.
    fn command(&self, dir: &Path, command: &str, args: &[&OsStr]) -> Command {
        let mut git = Command::new(&self.program);
        no_window(&mut git);
        own_group(&mut git);
        git.envs(self.base.wait().iter().map(|(key, value)| (key, value)));
        git.args(PINNED.iter().flat_map(|setting| ["-c", setting]))
            .arg("-C")
            .arg(dir)
            .args(command.split(' '))
            .args(args)
            .stdin(Stdio::null())
            .envs(self.env.iter().map(|(key, value)| (key, value)))
            .env("GIT_TERMINAL_PROMPT", "0")
            // A reading such as `status` must not lock the index the agent's git may need.
            .env("GIT_OPTIONAL_LOCKS", "0")
            // What git prints is parsed, in whatever language the user reads.
            .env("LC_ALL", "C");
        for key in REPOSITORY_ENV {
            git.env_remove(key);
        }
        git
    }
}

/// Refuses `values`, the revisions, branches and remotes `command` is to be given, when one
/// starts with `-`: git reads such a word as an option wherever it stands among its
/// arguments, and `--output=<file>` or `--upload-pack=<program>` make it write a file or run
/// a program. The end of a range is checked like its start, though only the start begins the
/// word. No branch, remote or revision git itself accepts starts that way, so nothing
/// valid is refused. This holds on every git version, which `--end-of-options` (git 2.24,
/// and not in every subcommand since) does not.
///
/// # Errors
///
/// Returns [`GitError::Rejected`] naming `command` and the first such value.
fn plain<'a>(command: &str, values: impl IntoIterator<Item = &'a String>) -> Result<(), GitError> {
    match values.into_iter().find(|value| value.starts_with('-')) {
        Some(value) => Err(GitError::Rejected {
            command: command.to_owned(),
            value: value.clone(),
        }),
        None => Ok(()),
    }
}

/// `path` on this computer, where git runs.
///
/// # Errors
///
/// Returns [`WrongMachine`] when it is on another machine.
pub(crate) fn here(path: &MachinePath) -> Result<&Path, WrongMachine> {
    path.on(&Machine::Local)
}

/// Refuses `path`, a folder `command` is to be given, when it starts with `-`, as [`plain`]
/// refuses a revision.
///
/// # Errors
///
/// Returns [`GitError::Rejected`] naming `command` and the path.
fn plain_path(command: &str, path: &Path) -> Result<(), GitError> {
    if path.as_os_str().as_encoded_bytes().first() == Some(&b'-') {
        return Err(GitError::Rejected {
            command: command.to_owned(),
            value: path.display().to_string(),
        });
    }
    Ok(())
}

/// Reads `pipe` to its end on a thread of its own and hands back what it read.
fn drain(pipe: Option<impl Read + Send + 'static>) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            // What was read before a failure is all there is to report.
            let _ = pipe.read_to_end(&mut bytes);
        }
        bytes
    })
}

/// `output` when git succeeded, else why it failed.
fn checked(command: &str, output: Output) -> Result<Output, GitError> {
    if output.status.success() {
        Ok(output)
    } else {
        Err(failed(command, &output))
    }
}

fn failed(command: &str, output: &Output) -> GitError {
    GitError::Failed {
        command: command.to_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    #[cfg(unix)]
    use partitur_process::testing::alive;

    use super::*;

    fn missing_program() -> Runner {
        Runner {
            program: "partitur-no-such-git".into(),
            base: ProcessEnv::ready(Vec::new()),
            env: Vec::new(),
            fetch_limit: Duration::from_secs(1),
            read_limit: Duration::from_secs(1),
            step_limit: Duration::from_secs(1),
            version: Arc::default(),
        }
    }

    #[test]
    fn a_git_that_cannot_be_started_is_a_spawn_error() {
        let runner = missing_program();
        let here = MachinePath::local(".");

        let answer = runner.query(&GitQuery::Changes(here.clone()));
        let fetched = runner.step(&GitStep::Fetch {
            repository: here,
            remote: "origin".into(),
        });

        for result in [answer.map(drop), fetched] {
            assert!(
                matches!(&result, Err(GitError::Spawn(reason)) if !reason.is_empty()),
                "expected a spawn error, got {result:?}"
            );
        }
    }

    #[test]
    fn the_process_env_reaches_git() {
        // A global config git cannot parse proves git saw the variable. An empty PATH would
        // not do: Windows still finds git through the parent's PATH and the system folders.
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("broken.gitconfig");
        std::fs::write(&config, "[broken\n").unwrap();
        let runner = Runner {
            program: "git".into(),
            base: ProcessEnv::ready(vec![(
                "GIT_CONFIG_GLOBAL".into(),
                config.to_string_lossy().into_owned(),
            )]),
            ..missing_program()
        };

        let result = runner
            .query(&GitQuery::Changes(MachinePath::local(".")))
            .map(drop);

        assert!(
            matches!(&result, Err(GitError::Failed { stderr, .. })
                if stderr.contains("bad config") && stderr.contains("broken.gitconfig")),
            "expected git to reject the config, got {result:?}"
        );
    }

    #[test]
    fn git_takes_no_optional_locks() {
        // A `git status` that refreshed the index would hold `index.lock` while the agent's
        // own git command in the same folder may need it.
        let git = missing_program().command(Path::new("."), "status", &[]);

        let locks = git
            .get_envs()
            .find(|(key, _)| *key == "GIT_OPTIONAL_LOCKS")
            .and_then(|(_, value)| value);

        assert_eq!(locks, Some(OsStr::new("0")));
    }

    #[test]
    fn every_git_process_is_pinned_against_configuration_and_locale() {
        let git = missing_program().command(Path::new("repo"), "worktree list", &[]);

        let args: Vec<_> = git.get_args().map(|arg| arg.to_string_lossy()).collect();
        assert_eq!(
            args,
            [
                "-c",
                "log.showSignature=false",
                "-c",
                "color.ui=false",
                "-c",
                "i18n.logOutputEncoding=UTF-8",
                "-C",
                "repo",
                "worktree",
                "list"
            ]
        );
        let locale = git
            .get_envs()
            .find(|(key, _)| *key == "LC_ALL")
            .and_then(|(_, value)| value);
        assert_eq!(locale, Some(OsStr::new("C")));
    }

    #[test]
    fn a_version_is_read_from_what_git_prints() {
        for (text, version) in [
            ("git version 2.43.0\n", Some((2, 43))),
            ("git version 2.39.3 (Apple Git-146)\n", Some((2, 39))),
            ("git version 2.45.1.windows.1\r\n", Some((2, 45))),
            ("git version 2.36.rc0", Some((2, 36))),
            ("git version 3.0", Some((3, 0))),
            ("git version 2.36-rc1", Some((2, 36))),
            ("git version 2", None),
            ("git version two.one", None),
            ("git version 2.x", None),
            ("version 2.43.0", None),
            ("", None),
        ] {
            assert_eq!(parse_version(text), version, "{text:?}");
        }
    }

    /// A git program that answers `version` with `version`, noting each such call as a line of
    /// the file `calls` beside it, and succeeds at anything else without printing.
    #[cfg(unix)]
    fn versioned_program(dir: &Path, version: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let program = dir.join("versioned-git");
        let script = format!(
            "#!/bin/sh\nfor word in \"$@\"; do\n  if [ \"$word\" = version ]; then\n    \
             echo asked >> '{calls}'\n    echo '{version}'\n    exit 0\n  fi\ndone\n",
            calls = dir.join("calls").display()
        );
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        program.to_string_lossy().into_owned()
    }

    #[cfg(unix)]
    #[test]
    fn a_git_that_is_too_old_is_refused_and_asked_only_once() {
        let dir = tempfile::tempdir().unwrap();
        let runner = Runner {
            program: versioned_program(dir.path(), "git version 2.35.9"),
            ..missing_program()
        };
        let too_old = Err(GitError::TooOld {
            found: "2.35".into(),
            minimum: "2.36".into(),
        });

        let answer = runner.query(&GitQuery::Changes(MachinePath::local(".")));
        let stepped = runner.clone().step(&GitStep::DeleteBranch {
            repository: MachinePath::local("."),
            branch: "old".into(),
        });

        assert_eq!(answer, too_old.clone());
        assert_eq!(stepped, too_old.map(drop));
        let calls = std::fs::read_to_string(dir.path().join("calls")).unwrap();
        assert_eq!(calls.lines().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_query_about_another_machine_starts_no_git() {
        let dir = tempfile::tempdir().unwrap();
        let runner = Runner {
            program: versioned_program(dir.path(), "git version 2.35.9"),
            ..missing_program()
        };
        let folder = partitur_core::testing::at_host("host", "/w");
        let refused = GitError::WrongMachine(here(&folder).unwrap_err());

        for query in [
            GitQuery::Inspect(folder.clone()),
            GitQuery::Changes(folder.clone()),
            GitQuery::TrackedChanges(folder.clone()),
            GitQuery::IsMerged {
                repository: folder.clone(),
                branch: "x".into(),
                base: "main".into(),
            },
            GitQuery::Toplevel(folder.clone()),
            GitQuery::Head(folder.clone()),
            GitQuery::MergeBase {
                folder: folder.clone(),
                a: "x".into(),
                b: "main".into(),
            },
            GitQuery::Log {
                folder: folder.clone(),
                from: "main".into(),
                to: "x".into(),
            },
            GitQuery::Diff {
                folder: folder.clone(),
                from: None,
                to: "x".into(),
            },
        ] {
            assert_eq!(runner.query(&query), Err(refused.clone()), "{query:?}");
        }
        assert!(!dir.path().join("calls").exists());
    }

    #[cfg(unix)]
    #[test]
    fn the_oldest_git_that_works_and_one_that_tells_no_version_are_let_through() {
        for version in ["git version 2.36.0", "git version 10.1.0", "something else"] {
            let dir = tempfile::tempdir().unwrap();
            let runner = Runner {
                program: versioned_program(dir.path(), version),
                ..missing_program()
            };

            let answer = runner.query(&GitQuery::Changes(MachinePath::local(".")));

            assert_eq!(answer, Ok(GitAnswer::Changes(0)), "{version}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_hanging_step_is_stopped_at_the_step_limit() {
        let dir = tempfile::tempdir().unwrap();
        let runner = Runner {
            program: hanging_program(dir.path()),
            read_limit: Duration::from_millis(100),
            step_limit: Duration::from_millis(200),
            ..missing_program()
        };
        let started = Instant::now();

        let stepped = runner.step(&GitStep::DeleteBranch {
            repository: MachinePath::local("."),
            branch: "gone".into(),
        });

        assert_eq!(
            stepped,
            Err(GitError::TimedOut {
                command: "branch".into(),
                seconds: 0
            })
        );
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(4),
            "stopped after {elapsed:?}"
        );
    }

    /// A git program that hangs for five seconds whatever it is asked.
    #[cfg(unix)]
    fn hanging_program(dir: &Path) -> String {
        use std::os::unix::fs::PermissionsExt;
        let program = dir.join("hanging-git");
        std::fs::write(&program, "#!/bin/sh\nsleep 5\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        program.to_string_lossy().into_owned()
    }

    #[cfg(unix)]
    #[test]
    fn a_hanging_query_is_stopped_at_the_read_limit() {
        let dir = tempfile::tempdir().unwrap();
        let runner = Runner {
            program: hanging_program(dir.path()),
            read_limit: Duration::from_millis(200),
            ..missing_program()
        };
        let started = Instant::now();

        let answer = runner.query(&GitQuery::Changes(MachinePath::local(".")));

        assert_eq!(
            answer,
            Err(GitError::TimedOut {
                command: "status".into(),
                seconds: 0
            })
        );
        // The program hangs for five seconds; anything well below that was stopped.
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(4),
            "stopped after {elapsed:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn timeout_ends_the_children_git_started() {
        use std::os::unix::fs::PermissionsExt;
        // A git that starts a child of its own, as a fetch starts ssh, and waits for it.
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("child.pid");
        let program = dir.path().join("forking-git");
        std::fs::write(
            &program,
            format!(
                "#!/bin/sh\nsleep 600 &\necho $! > '{0}.tmp'\nmv '{0}.tmp' '{0}'\nwait\n",
                pid_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let runner = Runner {
            program: program.to_string_lossy().into_owned(),
            // Headroom: under load the shell may need a while to start the child and write its pid.
            read_limit: Duration::from_secs(3),
            ..missing_program()
        };

        let answer = runner.query(&GitQuery::Changes(MachinePath::local(".")));

        assert_eq!(
            answer,
            Err(GitError::TimedOut {
                command: "status".into(),
                seconds: 3
            })
        );
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        let pid = pid.trim();
        // A killed child is a zombie until init reaps it, which `kill -0` still counts as alive.
        let running = |pid: &str| {
            alive(pid)
                && Command::new("ps")
                    .args(["-o", "stat=", "-p", pid])
                    .output()
                    .is_ok_and(|out| !String::from_utf8_lossy(&out.stdout).trim().starts_with('Z'))
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while running(pid) && Instant::now() < deadline {
            std::thread::sleep(POLL);
        }
        let survived = running(pid);
        if survived {
            let _ = Command::new("kill").args(["-KILL", pid]).status();
        }
        assert!(!survived, "git's child {pid} outlived the timeout");
    }

    /// A value git would take for an option. Were it handed on, `diff` and `log` would write
    /// the file it names, and `fetch` would run a program of the caller's choosing.
    const OPTION: &str = "--output=x";

    /// Whether `result` says that `value` was refused, naming it.
    fn refused<T: std::fmt::Debug>(result: &Result<T, GitError>, value: &str) -> bool {
        matches!(result, Err(GitError::Rejected { value: named, .. }) if named == value)
    }

    /// Every query that hands a caller's value on to git, with [`OPTION`] as that value. The
    /// runner's git does not exist, so anything but a refusal would be a spawn error.
    #[test]
    fn a_query_refuses_a_value_git_would_read_as_an_option() {
        let runner = missing_program();
        let folder = MachinePath::local(".");
        let (option, fine) = (OPTION.to_owned(), "main".to_owned());
        let queries = [
            GitQuery::IsMerged {
                repository: folder.clone(),
                branch: option.clone(),
                base: fine.clone(),
            },
            GitQuery::IsMerged {
                repository: folder.clone(),
                branch: fine.clone(),
                base: option.clone(),
            },
            GitQuery::MergeBase {
                folder: folder.clone(),
                a: option.clone(),
                b: fine.clone(),
            },
            GitQuery::MergeBase {
                folder: folder.clone(),
                a: fine.clone(),
                b: option.clone(),
            },
            GitQuery::Log {
                folder: folder.clone(),
                from: option.clone(),
                to: fine.clone(),
            },
            GitQuery::Log {
                folder: folder.clone(),
                from: fine.clone(),
                to: option.clone(),
            },
            GitQuery::Diff {
                folder: folder.clone(),
                from: Some(option.clone()),
                to: fine.clone(),
            },
            GitQuery::Diff {
                folder: folder.clone(),
                from: None,
                to: option.clone(),
            },
        ];

        for query in queries {
            let answer = runner.query(&query);
            assert!(refused(&answer, OPTION), "{query:?}: {answer:?}");
        }
    }

    #[test]
    fn a_step_refuses_a_value_git_would_read_as_an_option() {
        let runner = missing_program();
        let repository = MachinePath::local(".");
        let (option, fine) = (OPTION.to_owned(), "main".to_owned());
        let (dashed, path) = (MachinePath::local(OPTION), MachinePath::local("/tmp/w"));
        let steps = [
            GitStep::Fetch {
                repository: repository.clone(),
                remote: option.clone(),
            },
            GitStep::CreateBranch {
                repository: repository.clone(),
                branch: option.clone(),
                start: fine.clone(),
            },
            GitStep::CreateBranch {
                repository: repository.clone(),
                branch: fine.clone(),
                start: option.clone(),
            },
            GitStep::AddWorktree {
                repository: repository.clone(),
                path: path.clone(),
                branch: option.clone(),
                start: fine.clone(),
            },
            GitStep::AddWorktree {
                repository: repository.clone(),
                path: path.clone(),
                branch: fine.clone(),
                start: option.clone(),
            },
            GitStep::AddWorktree {
                repository: repository.clone(),
                path: dashed.clone(),
                branch: fine.clone(),
                start: fine.clone(),
            },
            GitStep::CheckoutWorktree {
                repository: repository.clone(),
                path: path.clone(),
                branch: option.clone(),
            },
            GitStep::CheckoutWorktree {
                repository: repository.clone(),
                path: dashed.clone(),
                branch: fine.clone(),
            },
            GitStep::RestoreHead {
                repository: repository.clone(),
                head: Head::Branch(option.clone()),
            },
            GitStep::RestoreHead {
                repository: repository.clone(),
                head: Head::Detached(option.clone()),
            },
            GitStep::RemoveWorktree {
                repository: repository.clone(),
                path: dashed,
            },
            GitStep::DeleteBranch {
                repository,
                branch: option,
            },
        ];

        for step in steps {
            let done = runner.step(&step);
            assert!(refused(&done, OPTION), "{step:?}: {done:?}");
        }
    }

    #[test]
    fn a_refusal_names_the_command_and_the_value() {
        let fetched = missing_program().step(&GitStep::Fetch {
            repository: MachinePath::local("."),
            remote: "--upload-pack=touch x".into(),
        });

        assert_eq!(
            fetched.unwrap_err().to_string(),
            "git fetch was not run: \"--upload-pack=touch x\" would be read as an option"
        );
    }

    /// With a real git: the diff that would have written the file named by `--output` is
    /// never run, so the file is not there.
    #[test]
    fn an_option_for_a_revision_writes_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let runner = Runner {
            program: "git".into(),
            ..missing_program()
        };
        let init = runner.text(dir.path(), "init", &[OsStr::new("--quiet")]);
        assert!(init.is_ok(), "{init:?}");
        let written = dir.path().join("written");

        let diff = runner.query(&GitQuery::Diff {
            folder: MachinePath::local(dir.path()),
            from: None,
            to: format!("--output={}", written.display()),
        });

        assert!(matches!(diff, Err(GitError::Rejected { .. })), "{diff:?}");
        assert!(!written.exists());
    }

    #[test]
    fn a_value_with_a_dash_inside_is_handed_on() {
        // Not refused: git is asked, and this runner's git cannot be started.
        let merged = missing_program().query(&GitQuery::MergeBase {
            folder: MachinePath::local("."),
            a: "feature-x".into(),
            b: "origin/fix-1".into(),
        });

        assert!(matches!(merged, Err(GitError::Spawn(_))), "{merged:?}");
    }
}
