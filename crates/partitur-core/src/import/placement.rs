//! Decides which Claude Code sessions are imported and where each goes. A session is skipped
//! when it ran in a scratch folder, was imported before, was driven by Partitur or is a copy of
//! a fuller file of the same account. Every other session is placed by its folder: a folder
//! that is a project's root puts it at project scope, a folder in a repository of a project at
//! that repository's scope, and a folder of a worktree outside the project is first mapped to
//! its main checkout. The module is pure: what the disk says about a folder arrives as
//! [`FolderFacts`].

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use super::ClaudeSession;
use crate::history_marks::HistoryMarks;
use crate::ids::{BackendId, BackendSessionId, ProjectId, SessionId};
use crate::machine_path::MachinePath;
use crate::project::Project;
use crate::review::ReviewMode;
use crate::session::{
    Fold, Role, Scope, Session, Status, TitleSource, Workspace, split_skill, title_from_prompt,
};

/// A Claude Code configuration folder and the backend whose sessions it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// The configured backend of the account.
    pub backend: BackendId,
    /// The account's configuration folder.
    pub folder: PathBuf,
}

/// A session file found in an account, parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// The backend of the account the file is in.
    pub backend: BackendId,
    /// The account's configuration folder.
    pub account: PathBuf,
    /// The session file.
    pub file: PathBuf,
    /// What the file holds.
    pub session: ClaudeSession,
}

/// What the disk says about a session's folder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FolderFacts {
    /// Whether the folder exists.
    pub exists: bool,
    /// The top of the folder's git worktree.
    pub git_top: Option<PathBuf>,
    /// The top of the repository's main worktree, the same as `git_top` unless the folder is in
    /// a linked worktree.
    pub main_checkout: Option<PathBuf>,
}

/// Why a candidate is not imported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    /// It ran in a temporary or scratch folder.
    Scratch,
    /// Its folder is gone and matches no project.
    Gone,
    /// An existing session already holds it.
    ImportedAlready,
    /// Partitur drove it.
    RanInPartitur,
    /// Another file of the same account holds the same conversation and more.
    Copy {
        /// The session that is kept.
        of: BackendSessionId,
    },
    /// It holds no conversation.
    Empty,
    /// Its file cannot be read.
    Unreadable,
}

/// Where an imported session goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    /// The project.
    pub project: ProjectId,
    /// The project or one of its repositories.
    pub scope: Scope,
    /// The workspace the session's folder is.
    pub workspace: Workspace,
}

/// Why `c` is not imported, `None` when it is. The checks run in the order of [`SkipReason`]'s
/// variants: scratch, imported already, ran in Partitur, copy.
#[must_use]
pub fn skip_reason(
    c: &Candidate,
    all: &[Candidate],
    existing: &[Session],
    temp_dir: &Path,
) -> Option<SkipReason> {
    let cwd = &c.session.cwd;
    if cwd.starts_with(temp_dir)
        || cwd
            .components()
            .any(|part| part.as_os_str() == "scratch-workspaces")
    {
        return Some(SkipReason::Scratch);
    }
    let id = &c.session.id;
    if existing
        .iter()
        .any(|s| s.backend == c.backend && s.backend_session.as_ref() == Some(id))
    {
        return Some(SkipReason::ImportedAlready);
    }
    if c.session.names_partitur
        || existing
            .iter()
            .any(|s| s.backend_session.as_ref() == Some(id))
    {
        return Some(SkipReason::RanInPartitur);
    }
    all.iter()
        .filter(|other| is_copy_of(c, other))
        .max_by_key(|other| {
            let kept = &other.session;
            (kept.message_ids.len(), kept.last_activity, kept.id.as_str())
        })
        .map(|other| SkipReason::Copy {
            of: other.session.id.clone(),
        })
}

/// Whether `other` holds all of `c`'s conversation and is the one to keep: it holds more, or
/// the same and was active later (the greater id on a tie).
fn is_copy_of(c: &Candidate, other: &Candidate) -> bool {
    let (mine, theirs) = (&c.session, &other.session);
    if other.account != c.account
        || mine.message_ids.is_empty()
        || !mine.message_ids.is_subset(&theirs.message_ids)
    {
        return false;
    }
    theirs.message_ids.len() > mine.message_ids.len()
        || (theirs.last_activity, theirs.id.as_str()) > (mine.last_activity, mine.id.as_str())
}

/// The folders of the new projects the candidates in no project need: for each such candidate
/// whose folder exists, its main checkout, else the folder. Sorted, without duplicates and
/// without a root a project has already.
#[must_use]
#[expect(
    clippy::disallowed_methods,
    reason = "the import reads this computer's Claude Code sessions"
)]
pub fn new_project_roots(
    cands: &[&Candidate],
    projects: &[Project],
    facts: &BTreeMap<PathBuf, FolderFacts>,
) -> Vec<PathBuf> {
    let roots: BTreeSet<PathBuf> = cands
        .iter()
        .filter(|c| place(c, projects, facts).is_none())
        .filter_map(|c| {
            let folder = &c.session.cwd;
            let fact = facts.get(folder)?;
            fact.exists
                .then(|| fact.main_checkout.clone().unwrap_or_else(|| folder.clone()))
        })
        .filter(|root| projects.iter().all(|p| p.root != MachinePath::local(root)))
        .collect();
    roots.into_iter().collect()
}

/// Where `c` goes, `None` when no project holds its folder (it is gone, or a new project has
/// to be made for it first).
#[must_use]
#[expect(
    clippy::disallowed_methods,
    reason = "the import reads this computer's Claude Code sessions"
)]
pub fn place(
    c: &Candidate,
    projects: &[Project],
    facts: &BTreeMap<PathBuf, FolderFacts>,
) -> Option<Placement> {
    let folder = &c.session.cwd;
    let fact = facts.get(folder).cloned().unwrap_or_default();
    let mapped = MachinePath::local(if fact.exists {
        main_checkout_path(folder, &fact)
    } else {
        folder.clone()
    });
    let (project, scope, repo_path) = projects
        .iter()
        .find(|p| p.root == mapped)
        .map(|p| (p, Scope::Project, None))
        .or_else(|| {
            projects
                .iter()
                .flat_map(|p| p.repositories.iter().map(move |r| (p, r)))
                .filter(|(_, r)| mapped.starts_with(&r.path))
                .max_by_key(|(_, r)| r.path.as_path().components().count())
                .map(|(p, r)| (p, Scope::Repository(r.id.clone()), Some(&r.path)))
        })?;
    let linked = fact.exists
        && fact.git_top.is_some()
        && fact.main_checkout.is_some()
        && fact.git_top != fact.main_checkout;
    let gone_worktree = !fact.exists
        && repo_path.is_some_and(|repo| {
            folder.strip_prefix(repo.as_path()).is_ok_and(|below| {
                below
                    .components()
                    .any(|part| is_worktrees(part.as_os_str()))
            })
        });
    let workspace = if linked || gone_worktree {
        Workspace::ExistingWorktree {
            branch: c.session.branch.clone().unwrap_or_default(),
            path: MachinePath::local(folder),
        }
    } else {
        Workspace::CheckedOut
    };
    Some(Placement {
        project: project.id.clone(),
        scope,
        workspace,
    })
}

/// The folder in the main checkout that `folder` is the counterpart of, `folder` itself when
/// it is not in a worktree whose main checkout is known.
fn main_checkout_path(folder: &Path, fact: &FolderFacts) -> PathBuf {
    match (&fact.git_top, &fact.main_checkout) {
        (Some(top), Some(main)) => folder
            .strip_prefix(top)
            .map_or_else(|_| folder.to_path_buf(), |inside| main.join(inside)),
        _ => folder.to_path_buf(),
    }
}

/// Whether a path component names a folder of worktrees: `worktrees`, or ending in
/// `-worktrees` or `_worktrees`.
fn is_worktrees(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    name == "worktrees" || name.ends_with("-worktrees") || name.ends_with("_worktrees")
}

/// The session Partitur holds for `c`, placed at `placement`: plain, idle and with the
/// instructions marked as sent, since the agent had its own. Its meta carries the marks of its
/// transcript, so loading it never has to read the history to fill them in.
#[must_use]
#[expect(
    clippy::disallowed_methods,
    reason = "the import reads this computer's Claude Code sessions"
)]
pub fn imported_session(c: &Candidate, placement: &Placement) -> Session {
    let s = &c.session;
    let (title, title_source) = match (&s.custom_title, &s.ai_title) {
        (Some(title), _) => (title.clone(), TitleSource::Given),
        (None, Some(title)) => (title.clone(), TitleSource::Derived),
        (None, None) => (title_from_prompt(&s.first_prompt), TitleSource::Derived),
    };
    Session {
        id: SessionId::new(),
        project: placement.project.clone(),
        scope: placement.scope.clone(),
        cwd: MachinePath::local(&s.cwd),
        title,
        backend_session: Some(s.id.clone()),
        backend: c.backend.clone(),
        model: None,
        effort: None,
        status: Status::Idle,
        role: Role::Plain,
        auto_allow: false,
        instructions_injected: true,
        created_at: s.created_at,
        archived: None,
        workspace: placement.workspace.clone(),
        child_defaults: None,
        first_prompt: s.first_prompt.clone(),
        skill: split_skill(&s.first_prompt).0,
        title_source,
        last_activity: s.last_activity,
        children: Fold::Folded,
        workflow: None,
        question: None,
        wait_reported: None,
        seen_branch: None,
        pending_settings: None,
        review_note: false,
        unread: false,
        shown_waiting: Vec::new(),
        review: ReviewMode::None,
        review_state: None,
        resolved_cwd: None,
        history: Some(HistoryMarks::of(&s.records)),
        reported: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;
    use crate::ids::RepositoryId;
    use crate::project::Repository;
    use crate::testing::at;

    fn repo(path: &str, is_root: bool) -> Repository {
        let name = path.rsplit('/').next().unwrap().to_owned();
        Repository {
            id: RepositoryId::try_from(name.as_str()).unwrap(),
            path: at(path),
            name,
            instruction_files: vec![],
            is_root,
        }
    }

    fn project(root: &str, repos: &[&str]) -> Project {
        Project {
            id: ProjectId::new(),
            root: at(root),
            name: root.rsplit('/').next().unwrap().to_owned(),
            repositories: repos.iter().map(|r| repo(r, *r == root)).collect(),
            instruction_files: vec![],
            closed: false,
            fold: Fold::Open,
        }
    }

    fn projects() -> Vec<Project> {
        vec![
            project("/w/iqip", &["/w/iqip/iqip-api", "/w/iqip/iqip-frontend"]),
            project("/home/u", &[]),
            project("/w/single", &["/w/single"]),
        ]
    }

    fn cand(id: &str, cwd: &str) -> Candidate {
        Candidate {
            backend: BackendId::trusted("claude"),
            account: "/acc".into(),
            file: format!("/acc/{id}.jsonl").into(),
            session: ClaudeSession {
                id: BackendSessionId::new(id),
                cwd: cwd.into(),
                created_at: 10,
                last_activity: 20,
                ai_title: None,
                custom_title: None,
                first_prompt: "hello".into(),
                branch: Some("IQIP-375".into()),
                names_partitur: false,
                message_ids: BTreeSet::from(["m1".to_owned()]),
                records: vec![],
                images: vec![],
            },
        }
    }

    fn with_messages(mut c: Candidate, ids: &[&str], last: u64) -> Candidate {
        c.session.message_ids = ids.iter().map(|s| (*s).to_owned()).collect();
        c.session.last_activity = last;
        c
    }

    fn facts(
        entries: &[(&str, bool, Option<&str>, Option<&str>)],
    ) -> BTreeMap<PathBuf, FolderFacts> {
        entries
            .iter()
            .map(|(path, exists, top, main)| {
                (
                    PathBuf::from(path),
                    FolderFacts {
                        exists: *exists,
                        git_top: top.map(PathBuf::from),
                        main_checkout: main.map(PathBuf::from),
                    },
                )
            })
            .collect()
    }

    fn repo_scope(name: &str) -> Scope {
        Scope::Repository(RepositoryId::try_from(name).unwrap())
    }

    fn existing_worktree(branch: &str, path: &str) -> Workspace {
        Workspace::ExistingWorktree {
            branch: branch.into(),
            path: at(path),
        }
    }

    /// Places a candidate in `cwd` and returns the index of its project with the scope and
    /// workspace.
    fn placed(
        ps: &[Project],
        cwd: &str,
        f: &BTreeMap<PathBuf, FolderFacts>,
    ) -> Option<(usize, Scope, Workspace)> {
        let p = place(&cand("a", cwd), ps, f)?;
        let index = ps.iter().position(|x| x.id == p.project).unwrap();
        Some((index, p.scope, p.workspace))
    }

    fn here(path: &str) -> (&str, bool, Option<&str>, Option<&str>) {
        (path, true, Some(path), Some(path))
    }

    #[test]
    fn root_session_is_project_scope() {
        let ps = projects();
        let f = facts(&[here("/w/iqip")]);
        assert_eq!(
            placed(&ps, "/w/iqip", &f),
            Some((0, Scope::Project, Workspace::CheckedOut))
        );
    }

    #[test]
    fn repo_subfolder_is_repo_scope() {
        let ps = projects();
        let f = facts(&[here("/w/iqip/iqip-frontend/client")]);
        assert_eq!(
            placed(&ps, "/w/iqip/iqip-frontend/client", &f),
            Some((0, repo_scope("iqip-frontend"), Workspace::CheckedOut))
        );
    }

    #[test]
    fn outside_worktree_maps_to_its_repo() {
        let ps = projects();
        let wt = "/w/iqip/iqip-api-worktrees/IQIP-375";
        let f = facts(&[(wt, true, Some(wt), Some("/w/iqip/iqip-api"))]);
        assert_eq!(
            placed(&ps, wt, &f),
            Some((0, repo_scope("iqip-api"), existing_worktree("IQIP-375", wt)))
        );
    }

    #[test]
    fn a_folder_inside_a_linked_worktree_maps_by_its_relative_path() {
        let ps = projects();
        let wt = "/elsewhere/wt/client";
        let f = facts(&[(
            wt,
            true,
            Some("/elsewhere/wt"),
            Some("/w/iqip/iqip-frontend"),
        )]);
        assert_eq!(
            placed(&ps, wt, &f),
            Some((
                0,
                repo_scope("iqip-frontend"),
                existing_worktree("IQIP-375", wt)
            ))
        );
    }

    #[test]
    fn a_linked_worktree_without_a_branch_has_an_empty_one() {
        let ps = projects();
        let wt = "/w/iqip/iqip-api-worktrees/x";
        let f = facts(&[(wt, true, Some(wt), Some("/w/iqip/iqip-api"))]);
        let mut c = cand("a", wt);
        c.session.branch = None;
        let p = place(&c, &ps, &f).unwrap();
        assert_eq!(p.workspace, existing_worktree("", wt));
    }

    #[test]
    fn an_unknown_main_checkout_is_not_a_linked_worktree() {
        let ps = projects();
        let f = facts(&[("/w/iqip/iqip-api", true, Some("/w/iqip/iqip-api"), None)]);
        assert_eq!(
            placed(&ps, "/w/iqip/iqip-api", &f),
            Some((0, repo_scope("iqip-api"), Workspace::CheckedOut))
        );
    }

    #[test]
    fn gone_worktree_matches_by_path() {
        let ps = projects();
        for (cwd, worktree) in [
            ("/w/iqip/iqip-api/.claude/worktrees/x", true),
            ("/w/iqip/iqip-api/wt-worktrees/x", true),
            ("/w/iqip/iqip-api/my_worktrees/x", true),
            ("/w/iqip/iqip-api/src/deep", false),
            ("/w/iqip/iqip-api/worktreesx", false),
            ("/w/iqip/iqip-api/xworktrees", false),
        ] {
            let f = facts(&[(cwd, false, None, None)]);
            let expected = if worktree {
                existing_worktree("IQIP-375", cwd)
            } else {
                Workspace::CheckedOut
            };
            assert_eq!(
                placed(&ps, cwd, &f),
                Some((0, repo_scope("iqip-api"), expected)),
                "{cwd}"
            );
        }
    }

    #[test]
    fn a_worktrees_component_above_the_repository_does_not_count() {
        let ps = vec![project("/w/x-worktrees/p", &["/w/x-worktrees/p/r"])];
        let f = facts(&[("/w/x-worktrees/p/r", false, None, None)]);
        assert_eq!(
            placed(&ps, "/w/x-worktrees/p/r", &f),
            Some((0, repo_scope("r"), Workspace::CheckedOut))
        );
    }

    #[test]
    fn a_gone_folder_without_facts_matches_by_path() {
        let ps = projects();
        assert_eq!(
            placed(&ps, "/w/iqip/iqip-api", &BTreeMap::new()),
            Some((0, repo_scope("iqip-api"), Workspace::CheckedOut))
        );
    }

    #[test]
    fn gone_folder_outside_projects_is_none() {
        let ps = projects();
        let f = facts(&[("/nowhere/x", false, None, None)]);
        assert_eq!(placed(&ps, "/nowhere/x", &f), None);
        assert!(new_project_roots(&[&cand("a", "/nowhere/x")], &ps, &f).is_empty());
    }

    #[test]
    fn home_root_swallows_nothing() {
        let ps = projects();
        let f = facts(&[here("/home/u/code/taffle"), here("/home/u")]);
        assert_eq!(placed(&ps, "/home/u/code/taffle", &f), None);
        assert_eq!(
            new_project_roots(&[&cand("a", "/home/u/code/taffle")], &ps, &f),
            vec![PathBuf::from("/home/u/code/taffle")]
        );
        assert_eq!(
            placed(&ps, "/home/u", &f),
            Some((1, Scope::Project, Workspace::CheckedOut))
        );
    }

    #[test]
    fn trailing_slash_matches() {
        let ps = projects();
        let f = facts(&[here("/w/iqip/iqip-api/")]);
        assert_eq!(
            placed(&ps, "/w/iqip/iqip-api/", &f),
            Some((0, repo_scope("iqip-api"), Workspace::CheckedOut))
        );
    }

    #[test]
    fn exact_root_beats_repository() {
        let mut ps = projects();
        ps.push(project("/w/iqip/iqip-api", &[]));
        let f = facts(&[here("/w/iqip/iqip-api")]);
        assert_eq!(
            placed(&ps, "/w/iqip/iqip-api", &f),
            Some((3, Scope::Project, Workspace::CheckedOut))
        );
    }

    #[test]
    fn the_deepest_repository_wins() {
        let ps = vec![
            project("/w/a", &["/w/a/r"]),
            project("/w/b", &["/w/a/r/inner"]),
        ];
        let f = facts(&[here("/w/a/r/inner/x")]);
        assert_eq!(
            placed(&ps, "/w/a/r/inner/x", &f),
            Some((1, repo_scope("inner"), Workspace::CheckedOut))
        );
    }

    #[test]
    fn a_single_repository_project_places_at_project_scope_in_its_root() {
        let ps = projects();
        let f = facts(&[here("/w/single"), here("/w/single/src")]);
        assert_eq!(
            placed(&ps, "/w/single", &f),
            Some((2, Scope::Project, Workspace::CheckedOut))
        );
        assert_eq!(
            placed(&ps, "/w/single/src", &f),
            Some((2, repo_scope("single"), Workspace::CheckedOut))
        );
    }

    #[test]
    fn new_roots_are_deduplicated_and_two_pass_safe() {
        let ps = projects();
        let f = facts(&[
            ("/w/new/a", true, None, None),
            ("/w/new", true, None, None),
            ("/w/iqip-x", true, Some("/w/iqip-x/sub"), Some("/w/iqip-x")),
            (
                "/w/iqip-x/sub",
                true,
                Some("/w/iqip-x/sub"),
                Some("/w/iqip-x"),
            ),
        ]);
        let cands: Vec<Candidate> = [
            "/w/new/a",
            "/w/new",
            "/w/iqip-x",
            "/w/iqip-x/sub",
            "/w/iqip",
        ]
        .iter()
        .map(|cwd| cand(cwd, cwd))
        .collect();
        let forward: Vec<&Candidate> = cands.iter().collect();
        let backward: Vec<&Candidate> = cands.iter().rev().collect();
        let expected = vec![
            PathBuf::from("/w/iqip-x"),
            PathBuf::from("/w/new"),
            PathBuf::from("/w/new/a"),
        ];
        assert_eq!(new_project_roots(&forward, &ps, &f), expected);
        assert_eq!(new_project_roots(&backward, &ps, &f), expected);
    }

    #[test]
    fn a_new_root_that_a_project_has_is_dropped() {
        let ps = vec![project("/w/new", &[])];
        let f = facts(&[
            ("/w/new/a", true, None, None),
            ("/w/other", true, None, None),
        ]);
        let (a, b) = (cand("a", "/w/new/a"), cand("b", "/w/other"));
        // /w/new/a is in no repository of /w/new, so it is a root of its own.
        assert_eq!(
            new_project_roots(&[&a, &b], &ps, &f),
            vec![PathBuf::from("/w/new/a"), PathBuf::from("/w/other")]
        );
        let root = cand("r", "/w/new");
        let f = facts(&[("/w/new", true, Some("/w/new"), Some("/w/new"))]);
        assert!(new_project_roots(&[&root], &[project("/w/new", &["/w/zzz"])], &f).is_empty());
    }

    #[test]
    fn a_new_root_for_a_folder_without_facts_does_not_exist() {
        let c = cand("a", "/w/new");
        assert!(new_project_roots(&[&c], &[], &BTreeMap::new()).is_empty());
    }

    fn skip(c: &Candidate, all: &[Candidate], existing: &[Session]) -> Option<SkipReason> {
        skip_reason(c, all, existing, Path::new("/tmp"))
    }

    fn stored(c: &Candidate, backend: &str) -> Session {
        let mut s = imported_session(
            c,
            &Placement {
                project: ProjectId::new(),
                scope: Scope::Project,
                workspace: Workspace::CheckedOut,
            },
        );
        s.backend = BackendId::trusted(match backend {
            "other" => "other",
            _ => "claude",
        });
        s
    }

    #[test]
    fn skip_scratch() {
        for cwd in [
            "/tmp/x",
            "/home/u/.config/Claude-main/scratch-workspaces/a/b",
        ] {
            let c = cand("a", cwd);
            assert_eq!(skip(&c, &[], &[]), Some(SkipReason::Scratch), "{cwd}");
        }
        let c = cand("a", "/tmpx/y");
        assert_eq!(skip(&c, &[], &[]), None);
        let c = cand("a", "/w/scratch-workspaces-not");
        assert_eq!(skip(&c, &[], &[]), None);
    }

    #[test]
    fn skip_imported_already() {
        let c = cand("a", "/w/iqip");
        let existing = [stored(&c, "claude")];
        assert_eq!(skip(&c, &[], &existing), Some(SkipReason::ImportedAlready));
    }

    #[test]
    fn skip_ran_in_partitur_by_marker() {
        let mut c = cand("a", "/w/iqip");
        c.session.names_partitur = true;
        assert_eq!(skip(&c, &[], &[]), Some(SkipReason::RanInPartitur));
    }

    #[test]
    fn skip_ran_in_partitur_by_known_id() {
        let c = cand("a", "/w/iqip");
        let existing = [stored(&c, "other")];
        assert_eq!(skip(&c, &[], &existing), Some(SkipReason::RanInPartitur));
    }

    #[test]
    fn a_session_of_another_id_is_not_known() {
        let c = cand("a", "/w/iqip");
        let existing = [stored(&cand("b", "/w/iqip"), "claude")];
        assert_eq!(skip(&c, &[], &existing), None);
    }

    #[test]
    fn skip_checks_run_in_order() {
        let mut c = cand("a", "/tmp/x");
        c.session.names_partitur = true;
        let existing = [stored(&c, "claude")];
        assert_eq!(skip(&c, &[], &existing), Some(SkipReason::Scratch));
        let c = cand("a", "/w/iqip");
        let mut marked = c.clone();
        marked.session.names_partitur = true;
        let existing = [stored(&c, "claude")];
        assert_eq!(
            skip(&marked, &[], &existing),
            Some(SkipReason::ImportedAlready)
        );
        let big = with_messages(cand("b", "/w/iqip"), &["m1", "m2"], 30);
        assert_eq!(
            skip(&marked, &[marked.clone(), big], &[]),
            Some(SkipReason::RanInPartitur)
        );
    }

    #[test]
    fn skip_copy_keeps_the_fuller_file() {
        let small = with_messages(cand("a", "/w/iqip"), &["m1"], 20);
        let big = with_messages(cand("b", "/w/iqip"), &["m1", "m2"], 10);
        let all = [small.clone(), big.clone()];
        assert_eq!(
            skip(&small, &all, &[]),
            Some(SkipReason::Copy {
                of: BackendSessionId::new("b")
            })
        );
        assert_eq!(skip(&big, &all, &[]), None);
    }

    #[test]
    fn skip_copy_of_the_same_set_keeps_the_later_then_the_greater_id() {
        let early = with_messages(cand("z", "/w/iqip"), &["m1", "m2"], 10);
        let late = with_messages(cand("a", "/w/iqip"), &["m1", "m2"], 11);
        let all = [early.clone(), late.clone()];
        assert_eq!(
            skip(&early, &all, &[]),
            Some(SkipReason::Copy {
                of: BackendSessionId::new("a")
            })
        );
        assert_eq!(skip(&late, &all, &[]), None);
        let low = with_messages(cand("a", "/w/iqip"), &["m1", "m2"], 10);
        let high = with_messages(cand("b", "/w/iqip"), &["m1", "m2"], 10);
        let all = [low.clone(), high.clone()];
        assert_eq!(
            skip(&low, &all, &[]),
            Some(SkipReason::Copy {
                of: BackendSessionId::new("b")
            })
        );
        assert_eq!(skip(&high, &all, &[]), None);
    }

    #[test]
    fn skip_copy_names_the_kept_file_of_nested_ones() {
        let a = with_messages(cand("a", "/w/iqip"), &["m1"], 10);
        let b = with_messages(cand("b", "/w/iqip"), &["m1", "m2"], 10);
        let c = with_messages(cand("c", "/w/iqip"), &["m1", "m2", "m3"], 10);
        let kept = Some(SkipReason::Copy {
            of: BackendSessionId::new("c"),
        });
        for all in [
            [a.clone(), b.clone(), c.clone()],
            [c.clone(), b.clone(), a.clone()],
            [b.clone(), c.clone(), a.clone()],
        ] {
            assert_eq!(skip(&a, &all, &[]), kept);
            assert_eq!(skip(&b, &all, &[]), kept);
            assert_eq!(skip(&c, &all, &[]), None);
        }
    }

    #[test]
    fn a_session_is_not_a_copy_of_itself_nor_across_accounts_nor_when_empty() {
        let c = with_messages(cand("a", "/w/iqip"), &["m1", "m2"], 10);
        assert_eq!(skip(&c, std::slice::from_ref(&c), &[]), None);
        let mut other = with_messages(cand("b", "/w/iqip"), &["m1", "m2", "m3"], 10);
        other.account = "/other".into();
        assert_eq!(skip(&c, &[c.clone(), other], &[]), None);
        let diverged = with_messages(cand("b", "/w/iqip"), &["m1", "m3", "m4"], 10);
        assert_eq!(skip(&c, &[c.clone(), diverged], &[]), None);
        let empty = with_messages(cand("e", "/w/iqip"), &[], 10);
        let other = with_messages(cand("f", "/w/iqip"), &[], 11);
        assert_eq!(skip(&empty, &[empty.clone(), other], &[]), None);
        let full = with_messages(cand("g", "/w/iqip"), &["m1"], 11);
        assert_eq!(skip(&empty, &[empty.clone(), full], &[]), None);
    }

    #[test]
    fn no_skip_for_an_ordinary_session() {
        let c = cand("a", "/w/iqip");
        assert_eq!(skip(&c, std::slice::from_ref(&c), &[]), None);
    }

    fn placement() -> Placement {
        Placement {
            project: ProjectId::new(),
            scope: repo_scope("iqip-api"),
            workspace: existing_worktree("b", "/w/x"),
        }
    }

    #[test]
    fn imported_session_fields() {
        let mut c = cand("sid", "/w/iqip/iqip-api");
        c.session.first_prompt = "/brainstorming import".into();
        c.session.created_at = 5;
        c.session.last_activity = 9;
        let p = placement();
        let s = imported_session(&c, &p);
        assert_eq!(s.role, Role::Plain);
        assert_eq!(s.review, ReviewMode::None);
        assert_eq!(s.review_state, None);
        assert_eq!(s.status, Status::Idle);
        assert!(s.instructions_injected);
        assert!(!s.auto_allow);
        assert_eq!(s.project, p.project);
        assert_eq!(s.scope, p.scope);
        assert_eq!(s.workspace, p.workspace);
        assert_eq!(s.cwd, at("/w/iqip/iqip-api"));
        assert_eq!(s.backend_session, Some(BackendSessionId::new("sid")));
        assert_eq!(s.backend, BackendId::trusted("claude"));
        assert_eq!(s.skill.as_deref(), Some("/brainstorming"));
        assert_eq!(s.first_prompt, "/brainstorming import");
        assert_eq!((s.created_at, s.last_activity), (5, 9));
        assert_eq!(s.children, Fold::Folded);
        assert_eq!(s.archived, None);
        assert_eq!((s.model, s.effort), (None, None));
        assert_eq!(s.history, Some(HistoryMarks::default()));
        c.session.records = vec![crate::record::TranscriptRecord::UserText("hi".into())];
        assert_eq!(
            imported_session(&c, &p).history,
            Some(HistoryMarks {
                has_entries: true,
                has_history: true,
                open_permissions: vec![],
            })
        );
    }

    #[test]
    fn imported_session_titles() {
        let p = placement();
        let mut c = cand("a", "/w/iqip");
        let s = imported_session(&c, &p);
        assert_eq!(
            (s.title.as_str(), s.title_source),
            ("hello", TitleSource::Derived)
        );
        c.session.ai_title = Some("AI".into());
        let s = imported_session(&c, &p);
        assert_eq!(
            (s.title.as_str(), s.title_source),
            ("AI", TitleSource::Derived)
        );
        c.session.custom_title = Some("Mine".into());
        let s = imported_session(&c, &p);
        assert_eq!(
            (s.title.as_str(), s.title_source),
            ("Mine", TitleSource::Given)
        );
        assert_eq!(s.skill, None);
        assert_ne!(s.id, imported_session(&c, &p).id);
    }
}
