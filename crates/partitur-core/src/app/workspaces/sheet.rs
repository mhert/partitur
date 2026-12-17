//! The delete sheet's lines, what each offers once git answered, and what a delete removes of
//! them, as the sheet showed it; the rules of [`Workspaces`](super::Workspaces) that read them,
//! and those that plan the removal again from its fresh reading.

use std::path::{Path, PathBuf};

use super::Cleanup;
use crate::app::sessions::Sessions;
use crate::files::FilesRequestId;
use crate::git::{GitAnswer, GitError, GitQuery, GitStep, Head, RepoInfo, WorktreeInfo};
use crate::ids::{GitRequestId, ProjectId, SessionId};
use crate::project::{Project, Repository};
use crate::session::{Scope, Session};
use crate::view_model::{BranchCleanup, WorktreeCleanup};

/// The cleanup lines of one delete sheet.
#[derive(Debug)]
pub(super) struct Sheet {
    /// The request reading the lines, `None` when it could not be queued.
    pub(super) request: Option<GitRequestId>,
    /// The request resolving the worktrees the lines recorded, while it is on its way.
    pub(super) resolving: Option<FilesRequestId>,
    /// What git answered to `request` while the worktrees were still being resolved.
    pub(super) held: Option<Vec<Result<GitAnswer, GitError>>>,
    /// One line per session that made a worktree or a branch, in family order.
    pub(super) lines: Vec<Line>,
}

/// One session that made a worktree or a branch, with what git answered about it.
#[derive(Debug)]
pub(in crate::app) struct Line {
    /// The session.
    pub(super) session: SessionId,
    /// Its title.
    pub(super) title: String,
    /// The repository it made its worktree or branch in.
    pub(super) repository: Repository,
    /// The branch it made and the branch it started it from, `None` when it made none.
    pub(super) branch: Option<(String, String)>,
    /// The worktree it made, as recorded, `None` when it made none.
    pub(super) worktree: Option<PathBuf>,
    /// The canonical form of `worktree`, once resolved, `None` when it cannot be resolved.
    pub(super) canonical: Option<PathBuf>,
    /// The sessions outside the family that may work in `worktree`, in the order they were
    /// added.
    outsiders: Vec<Outsider>,
    /// The titles of the sessions outside the family that work on `branch` in `repository`,
    /// in the order they were added.
    branch_users: Vec<String>,
    /// What can be removed, `None` while git has not answered.
    pub(super) offer: Option<Offer>,
}

/// A session outside the family of a sheet, of any project, with the folders it works in: its
/// `cwd` and the one git resolved it to.
#[derive(Debug)]
struct Outsider {
    title: String,
    folders: Vec<PathBuf>,
}

/// What a line offers to remove.
#[derive(Debug, Default)]
pub(super) struct Offer {
    pub(super) worktree: Option<WorktreeCleanup>,
    /// What the worktree had checked out, while it is offered.
    head: Option<Head>,
    pub(super) branch: Option<BranchCleanup>,
}

/// What a delete removes in one repository, as the sheet showed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Removal {
    /// The project the repository belongs to.
    pub(super) project: ProjectId,
    /// The repository.
    pub(super) repository: Repository,
    /// What is removed for each session, in family order.
    pub(super) members: Vec<Removing>,
}

/// What is removed for one session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Removing {
    pub(super) worktree: Option<ShownWorktree>,
    pub(super) branch: Option<ShownBranch>,
}

/// A worktree checked for removal, as the sheet showed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ShownWorktree {
    /// Where it is, as git listed it.
    pub(super) path: PathBuf,
    /// What it had checked out.
    head: Head,
    /// How many uncommitted or untracked entries the sheet showed, `None` when git could
    /// not tell.
    changes: Option<usize>,
    /// The folders a session working in it has: as git listed it, as the session recorded it
    /// and in its canonical form.
    folders: Vec<PathBuf>,
}

/// A branch checked for deletion, as the sheet showed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ShownBranch {
    /// The branch name.
    pub(super) name: String,
    /// The branch the session started it from.
    base: String,
    /// Whether the sheet showed it merged into `base`.
    merged: bool,
}

impl Sheet {
    /// Fills the lines with the `answers` git gave to the sheet's request.
    pub(super) fn fill(&mut self, answers: Vec<Result<GitAnswer, GitError>>) {
        let mut answers = answers.into_iter();
        for line in &mut self.lines {
            let inspect = answers.next();
            let changes = line.worktree.as_ref().and_then(|_| answers.next());
            let merged = line.branch.as_ref().and_then(|_| answers.next());
            line.offer = Some(offer(
                line,
                inspect,
                change_count(changes),
                is_merged(merged),
            ));
        }
    }
}

/// The line of `session` in `project`, with the sessions `outsiders` outside its family, of
/// any project, that may hold back what it offers, `projects` holding the projects they
/// belong to; `None` for a session that made neither a worktree nor a branch, or one whose
/// repository the project no longer has.
pub(in crate::app) fn line(
    project: &Project,
    session: &Session,
    outsiders: &[Session],
    projects: &[Project],
) -> Option<Line> {
    let workspace = &session.workspace;
    let branch = workspace
        .made_branch()
        .zip(workspace.base())
        .map(|(branch, base)| (branch.to_owned(), base.to_owned()));
    let worktree = workspace.made_worktree().map(Path::to_path_buf);
    if branch.is_none() && worktree.is_none() {
        return None;
    }
    let repository = repository_of(project, session)?;
    let branch_users = branch
        .as_ref()
        .map(|(name, _)| {
            outsiders
                .iter()
                .filter(|other| {
                    let known = projects.iter().find(|known| known.id == other.project);
                    works_on(known, other, repository, name)
                })
                .map(|other| other.title.clone())
                .collect()
        })
        .unwrap_or_default();
    let outsiders = outsiders
        .iter()
        .map(|other| Outsider {
            title: other.title.clone(),
            folders: std::iter::once(&other.cwd)
                .chain(&other.resolved_cwd)
                .cloned()
                .collect(),
        })
        .collect();
    Some(Line {
        session: session.id.clone(),
        title: session.title.clone(),
        repository: repository.clone(),
        branch,
        worktree,
        canonical: None,
        outsiders,
        branch_users,
        offer: None,
    })
}

/// The repository of `project` that `session` works in, `None` when the project no longer
/// has it.
fn repository_of<'a>(project: &'a Project, session: &Session) -> Option<&'a Repository> {
    project
        .repositories
        .iter()
        .find(|repository| match &session.scope {
            Scope::Repository(id) => repository.id == *id,
            Scope::Project => repository.is_root,
        })
}

/// Whether `session`, a session of `project`, works on the branch `name` of `repository`: its
/// workspace names the branch and the repository it works in has the same path, as the
/// projects record them; `false` when its project is not known (`None`) or no longer has that
/// repository.
fn works_on(
    project: Option<&Project>,
    session: &Session,
    repository: &Repository,
    name: &str,
) -> bool {
    session.workspace.branch() == Some(name)
        && project
            .and_then(|project| repository_of(project, session))
            .is_some_and(|at| at.path == repository.path)
}

/// Whether a session with the `folders` it works in works in the worktree with the folders
/// `worktree`: one of its folders is one of them or lies below one, compared by whole path
/// components, so `/wt/feat-x-2` is not below `/wt/feat-x`.
fn works_in<'a>(folders: impl IntoIterator<Item = &'a PathBuf>, worktree: &[&Path]) -> bool {
    folders
        .into_iter()
        .any(|folder| worktree.iter().any(|at| folder.starts_with(at)))
}

impl Line {
    /// The titles of the sessions outside the family that work in the line's worktree or in a
    /// folder below it, compared as it was recorded and in its canonical form, like git's
    /// listing of it.
    fn worktree_users(&self) -> Vec<String> {
        let Some(recorded) = &self.worktree else {
            return Vec::new();
        };
        let worktree: Vec<&Path> = std::iter::once(recorded.as_path())
            .chain(self.canonical.as_deref())
            .collect();
        self.outsiders
            .iter()
            .filter(|other| works_in(&other.folders, &worktree))
            .map(|other| other.title.clone())
            .collect()
    }
}

/// The queries that read `line`: its repository, its worktree's changes when it has one,
/// and whether its branch is merged into its base.
pub(super) fn line_queries(line: &Line) -> Vec<GitQuery> {
    let repository = line.repository.path.clone();
    let mut queries = vec![GitQuery::Inspect(repository.clone())];
    queries.extend(line.worktree.clone().map(GitQuery::Changes));
    queries.extend(
        line.branch
            .clone()
            .map(|(branch, base)| GitQuery::IsMerged {
                repository,
                branch,
                base,
            }),
    );
    queries
}

/// What `line` offers once git answered `inspect` about it, with its worktree's `changes`
/// and whether its branch is `merged`.
fn offer(
    line: &Line,
    inspect: Option<Result<GitAnswer, GitError>>,
    changes: Option<usize>,
    merged: bool,
) -> Offer {
    let Some(Ok(GitAnswer::Repo(info))) = inspect else {
        return Offer::default();
    };
    let listed = line
        .worktree
        .as_deref()
        .and_then(|recorded| listed_worktree(&info, recorded, line.canonical.as_ref()));
    let own = listed.map(|worktree| worktree.path.clone());
    let head = listed.map(|worktree| worktree.head.clone());
    let worktree = own.clone().map(|path| WorktreeCleanup {
        path,
        changes,
        used_by: line.worktree_users(),
    });
    let made = line.branch.as_ref().map(|(name, _)| name);
    let branch = made.filter(|name| info.has_branch(name)).map(|name| {
        let at = info.checked_out_at(name);
        let in_own_worktree = at.is_some() && at == own.as_deref();
        BranchCleanup {
            name: name.clone(),
            merged,
            checked_out: at.filter(|_| !in_own_worktree).map(Path::to_path_buf),
            in_own_worktree,
            prunable: info.worktrees.iter().any(|worktree| {
                worktree.prunable
                    && matches!(&worktree.head, Head::Branch(branch) if branch == name)
            }),
            used_by: line.branch_users.clone(),
        }
    });
    Offer {
        worktree,
        head,
        branch,
    }
}

/// The worktree git lists for the one recorded at `recorded`, compared as it is and in its
/// `canonical` form, since git lists real paths; `None` when git lists no such worktree
/// besides the main checkout, or only a prunable one.
fn listed_worktree<'a>(
    info: &'a RepoInfo,
    recorded: &Path,
    canonical: Option<&PathBuf>,
) -> Option<&'a WorktreeInfo> {
    info.worktrees.iter().skip(1).find(|worktree| {
        !worktree.prunable && (worktree.path == recorded || canonical == Some(&worktree.path))
    })
}

/// What a delete removes for `line` with the boxes `checked`, `None` when nothing.
pub(super) fn removing(line: &Line, offer: &Offer, checked: &Cleanup) -> Option<Removing> {
    let worktree = offer
        .worktree
        .as_ref()
        .zip(offer.head.as_ref())
        .filter(|(worktree, _)| checked.remove_worktree && worktree.used_by.is_empty())
        .map(|(worktree, head)| ShownWorktree {
            path: worktree.path.clone(),
            head: head.clone(),
            changes: worktree.changes,
            folders: std::iter::once(&worktree.path)
                .chain(&line.worktree)
                .chain(&line.canonical)
                .cloned()
                .collect(),
        });
    let branch = offer
        .branch
        .as_ref()
        .zip(line.branch.as_ref())
        .filter(|(branch, _)| {
            checked.delete_branch
                && branch.checked_out.is_none()
                && !branch.prunable
                && branch.used_by.is_empty()
                && (offer.worktree.is_none() || worktree.is_some())
        })
        .map(|(branch, (_, base))| ShownBranch {
            name: branch.name.clone(),
            base: base.clone(),
            merged: branch.merged,
        });
    (worktree.is_some() || branch.is_some()).then_some(Removing { worktree, branch })
}

/// The queries that read a repository again for `removal`: the repository, then for each
/// session its worktree's changes and whether its branch is merged, for what is removed.
pub(super) fn removal_queries(removal: &Removal) -> Vec<GitQuery> {
    let repository = removal.repository.path.clone();
    let mut queries = vec![GitQuery::Inspect(repository.clone())];
    for member in &removal.members {
        if let Some(worktree) = &member.worktree {
            queries.push(GitQuery::Changes(worktree.path.clone()));
        }
        if let Some(branch) = &member.branch {
            queries.push(GitQuery::IsMerged {
                repository: repository.clone(),
                branch: branch.name.clone(),
                base: branch.base.clone(),
            });
        }
    }
    queries
}

/// Why the fresh reading of a repository, answered with `answer`, shows nothing.
pub(super) fn unreadable(answer: Option<Result<GitAnswer, GitError>>) -> String {
    match answer {
        Some(Err(error)) => error.to_string(),
        _ => "git did not describe the repository".into(),
    }
}

/// How many uncommitted or untracked entries a `Changes` `answer` counts, `None` when git
/// could not tell.
fn change_count(answer: Option<Result<GitAnswer, GitError>>) -> Option<usize> {
    answer.and_then(Result::ok).and_then(|answer| match answer {
        GitAnswer::Changes(count) => Some(count),
        GitAnswer::Repo(_)
        | GitAnswer::Merged(_)
        | GitAnswer::Folder(_)
        | GitAnswer::Commit(_)
        | GitAnswer::Log(_)
        | GitAnswer::Diff(_) => None,
    })
}

/// Whether an `IsMerged` `answer` says merged; a failed check counts as not merged.
fn is_merged(answer: Option<Result<GitAnswer, GitError>>) -> bool {
    answer.is_some_and(|answer| answer == Ok(GitAnswer::Merged(true)))
}

/// Why the worktree `shown` is kept, given the fresh reading `info` and its `changes`;
/// `None` when it still is what the sheet showed.
fn worktree_kept(info: &RepoInfo, shown: &ShownWorktree, changes: Option<usize>) -> Option<String> {
    let path = shown.path.display();
    let listed = info
        .worktrees
        .iter()
        .skip(1)
        .find(|worktree| !worktree.prunable && worktree.path == shown.path);
    match listed {
        None => Some(format!("worktree {path} is no longer there")),
        Some(worktree) if worktree.head != shown.head => {
            Some(format!("worktree {path} has something else checked out"))
        }
        Some(_) if shown.changes.is_some() && changes != shown.changes => Some(match changes {
            Some(count) => format!("worktree {path} has {count} uncommitted files now"),
            None => format!("worktree {path} could not be checked for uncommitted files"),
        }),
        Some(_) => None,
    }
}

/// Why the branch `shown` is kept, given the fresh reading `info` and whether it is
/// `merged`, when the worktree at `removed` is removed before it; `None` when it still is
/// what the sheet showed. A worktree git considers prunable still holds its branch, as git
/// refuses to delete it then.
fn branch_kept(
    info: &RepoInfo,
    shown: &ShownBranch,
    merged: bool,
    removed: Option<&Path>,
) -> Option<String> {
    let name = &shown.name;
    if !info.has_branch(name) {
        return Some(format!("branch {name} is gone"));
    }
    let holding = info.worktrees.iter().find(|worktree| {
        matches!(&worktree.head, Head::Branch(held) if held == name)
            && Some(worktree.path.as_path()) != removed
    });
    if let Some(worktree) = holding {
        let at = worktree.path.display();
        return Some(format!("branch {name} is checked out at {at}"));
    }
    if shown.merged && !merged {
        return Some(format!(
            "branch {name} has commits not merged into {}",
            shown.base
        ));
    }
    None
}

/// What still removes what the sheet showed of `removal`, from the fresh reading `info` of its
/// repository and the `answers` that follow it, as steps in member order, each worktree before
/// its branch; and why the rest is kept, in the same order. What one of the `sessions` works in
/// or on now is kept, a worktree's branch with it.
pub(super) fn plan(
    removal: &Removal,
    info: &RepoInfo,
    mut answers: impl Iterator<Item = Result<GitAnswer, GitError>>,
    sessions: &Sessions,
) -> (Vec<GitStep>, Vec<String>) {
    let path = &removal.repository.path;
    let mut steps = Vec::new();
    let mut kept = Vec::new();
    for member in &removal.members {
        let mut removed = None;
        if let Some(shown) = &member.worktree {
            let changes = change_count(answers.next());
            let reason =
                worktree_held(sessions, shown).or_else(|| worktree_kept(info, shown, changes));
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
            let with_kept_worktree =
                member
                    .worktree
                    .as_ref()
                    .filter(|_| removed.is_none())
                    .map(|worktree| {
                        let path = worktree.path.display();
                        format!("branch {} stays with the worktree {path}", shown.name)
                    });
            let reason = with_kept_worktree
                .or_else(|| branch_held(sessions, &removal.repository, shown))
                .or_else(|| branch_kept(info, shown, merged, removed));
            match reason {
                Some(reason) => kept.push(reason),
                None => steps.push(GitStep::DeleteBranch {
                    repository: path.clone(),
                    branch: shown.name.clone(),
                }),
            }
        }
    }
    (steps, kept)
}

/// Takes out of `removing` in `repository` what one of the `sessions`, of any project, works in
/// or on now, the branch of a worktree kept with it, and returns why.
pub(super) fn hold_back(
    sessions: &Sessions,
    repository: &Repository,
    removing: &mut Removing,
) -> Vec<String> {
    let mut held = Vec::new();
    if let Some(shown) = &removing.worktree
        && let Some(reason) = worktree_held(sessions, shown)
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
        && let Some(reason) = branch_held(sessions, repository, shown)
    {
        held.push(reason);
        removing.branch = None;
    }
    held
}

/// Why the worktree `shown` is kept because one of the `sessions` works in it or in a folder
/// below it now, of any project, open or closed, archived or not; `None` when none does.
fn worktree_held(sessions: &Sessions, shown: &ShownWorktree) -> Option<String> {
    let worktree: Vec<&Path> = shown.folders.iter().map(PathBuf::as_path).collect();
    let using = sessions.all().iter().filter(|session| {
        works_in(
            std::iter::once(&session.cwd).chain(&session.resolved_cwd),
            &worktree,
        )
    });
    let path = shown.path.display();
    in_use_by(using).map(|users| format!("worktree {path} is {users}"))
}

/// Why the branch `shown` of `repository` is kept because one of the `sessions` works on it now
/// in a repository at the same path, of any project, open or closed, archived or not; `None`
/// when none does. A session whose project `sessions` do not know any more works on nothing.
fn branch_held(
    sessions: &Sessions,
    repository: &Repository,
    shown: &ShownBranch,
) -> Option<String> {
    let using = sessions.all().iter().filter(|session| {
        works_on(
            sessions.project(&session.project),
            session,
            repository,
            &shown.name,
        )
    });
    in_use_by(using).map(|users| format!("branch {} is {users}", shown.name))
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
