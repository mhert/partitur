//! What git says about the folder a Claude Code session ran in. [`folder_facts`] asks
//! `git rev-parse` for the top of the folder's worktree and the repository's common git folder,
//! whose parent is the main checkout. A folder that does not exist is not asked about, and one
//! git does not know, or a git that fails, leaves only the fact that the folder exists. The
//! `GIT_DIR` family of variables is cleared, so an import started from a git hook asks about the
//! folder and not about the hook's repository.

use std::path::{Path, PathBuf};
use std::process::Command;

use partitur_core::import::FolderFacts;

/// The variables that would make git look at another repository than the folder's.
const REPOSITORY_VARIABLES: [&str; 4] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
];

/// Whether `folder` exists and, when git knows it, the top of its worktree and the main
/// checkout of its repository.
pub fn folder_facts(folder: &Path) -> FolderFacts {
    if !folder.is_dir() {
        return FolderFacts::default();
    }
    let (git_top, main_checkout) = repository(folder).unzip();
    FolderFacts {
        exists: true,
        git_top,
        main_checkout,
    }
}

/// The top of `folder`'s worktree and the main checkout, `None` when git fails for it.
fn repository(folder: &Path) -> Option<(PathBuf, PathBuf)> {
    let mut git = Command::new("git");
    git.arg("-C").arg(folder).args([
        "rev-parse",
        "--path-format=absolute",
        "--show-toplevel",
        "--git-common-dir",
    ]);
    for name in REPOSITORY_VARIABLES {
        git.env_remove(name);
    }
    let output = partitur_process::no_window(&mut git).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let mut lines = text.lines();
    let top = PathBuf::from(lines.next()?);
    let main = Path::new(lines.next()?).parent()?.to_path_buf();
    Some((top, main))
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use crate::test_support::processes;

    /// Runs git with `args` in `dir`, isolated from the user's and the system's configuration,
    /// and fails the test when it fails.
    pub(crate) fn git(dir: &Path, args: &[&str]) {
        let mut git = Command::new("git");
        git.current_dir(dir)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1");
        for name in REPOSITORY_VARIABLES {
            git.env_remove(name);
        }
        let output = git.output().unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
    }

    /// A new repository at `dir` with one commit.
    pub(crate) fn init_repo(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "--quiet", "--initial-branch=main"]);
        git(dir, &["config", "user.name", "Partitur Test"]);
        git(dir, &["config", "user.email", "test@partitur.invalid"]);
        git(dir, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
    }

    #[test]
    fn folder_facts_of_main_checkout_and_linked_worktree() {
        let _processes = processes();
        let dir = tempfile::tempdir().unwrap();
        let root = partitur_process::canonical(dir.path()).unwrap();
        let repo = root.join("repo");
        init_repo(&repo);
        std::fs::create_dir(repo.join("sub")).unwrap();
        let linked = root.join("linked");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "--quiet",
                "-b",
                "feature",
                linked.to_str().unwrap(),
            ],
        );

        assert_eq!(
            folder_facts(&repo.join("sub")),
            FolderFacts {
                exists: true,
                git_top: Some(repo.clone()),
                main_checkout: Some(repo.clone()),
            }
        );
        assert_eq!(
            folder_facts(&linked),
            FolderFacts {
                exists: true,
                git_top: Some(linked.clone()),
                main_checkout: Some(repo),
            }
        );
    }

    #[test]
    fn folder_facts_of_plain_and_missing_folders() {
        let _processes = processes();
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            folder_facts(dir.path()),
            FolderFacts {
                exists: true,
                git_top: None,
                main_checkout: None,
            }
        );
        assert_eq!(
            folder_facts(&dir.path().join("gone")),
            FolderFacts::default()
        );
    }
}
