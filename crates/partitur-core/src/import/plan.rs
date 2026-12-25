//! Plans an import of Claude Code sessions and reports it. [`build_plan`] runs every candidate
//! through the skip checks and the placement, against the existing projects and the projects the
//! import would create, and keeps what is placed as [`Planned`] sessions, sorted by project and
//! then by age, and what is not as [`Skipped`] ones. [`render`] writes the plan as the text the
//! command prints: the sessions per project and scope, the skipped ones grouped by reason with
//! up to five of their folders each, and a closing line with the totals. The module is pure.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use super::{
    Candidate, FolderFacts, ImportedImage, SkipReason, imported_session, place, skip_reason,
};
use crate::ids::ProjectId;
use crate::project::Project;
use crate::record::TranscriptRecord;
use crate::session::{Scope, Session};

/// The most folders a skip group names.
const FOLDERS_SHOWN: usize = 5;

/// A session the import creates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Planned {
    /// The project the session goes into.
    pub project: ProjectId,
    /// The session Partitur will hold.
    pub session: Session,
    /// The session's transcript.
    pub records: Vec<TranscriptRecord>,
    /// The images the transcript carried.
    pub images: Vec<ImportedImage>,
}

/// A session file the import leaves alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    /// The session file.
    pub file: PathBuf,
    /// The folder the session ran in, when the file could be read far enough to tell.
    pub folder: Option<PathBuf>,
    /// Why it is left.
    pub reason: SkipReason,
}

/// What an import does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportPlan {
    /// The projects to create first.
    pub new_projects: Vec<Project>,
    /// The sessions to create, sorted by project and then by creation time.
    pub imports: Vec<Planned>,
    /// The files that are left, the unreadable ones first.
    pub skipped: Vec<Skipped>,
}

/// Plans the import of `cands`. `unreadable` holds the files the caller could not parse and
/// comes first among the skipped ones. A candidate that is not skipped is placed in `projects`
/// and `new_projects` together; one that fits none is skipped as gone. A new project that no
/// planned session goes into is left out of the plan, so no empty project is created.
#[must_use]
pub fn build_plan(
    cands: Vec<Candidate>,
    unreadable: Vec<Skipped>,
    projects: &[Project],
    mut new_projects: Vec<Project>,
    existing: &[Session],
    facts: &BTreeMap<PathBuf, FolderFacts>,
    temp_dir: &Path,
) -> ImportPlan {
    let everywhere: Vec<Project> = projects.iter().chain(&new_projects).cloned().collect();
    let reasons: Vec<Option<SkipReason>> = cands
        .iter()
        .map(|c| skip_reason(c, &cands, existing, temp_dir))
        .collect();
    let mut skipped = unreadable;
    let mut imports = Vec::new();
    for (c, reason) in cands.into_iter().zip(reasons) {
        if let Some(reason) = reason {
            skipped.push(skipped_for(&c, reason));
        } else if let Some(placement) = place(&c, &everywhere, facts) {
            let session = imported_session(&c, &placement);
            imports.push(Planned {
                project: placement.project,
                session,
                records: c.session.records,
                images: c.session.images,
            });
        } else {
            skipped.push(skipped_for(&c, SkipReason::Gone));
        }
    }
    let rank = |id: &ProjectId| everywhere.iter().position(|p| p.id == *id);
    imports.sort_by_key(|p| (rank(&p.project), p.session.created_at));
    new_projects.retain(|project| imports.iter().any(|p| p.project == project.id));
    ImportPlan {
        new_projects,
        imports,
        skipped,
    }
}

fn skipped_for(c: &Candidate, reason: SkipReason) -> Skipped {
    Skipped {
        file: c.file.clone(),
        folder: Some(c.session.cwd.clone()),
        reason,
    }
}

/// The plan as text. `dry_run` words the closing line as what would happen.
#[must_use]
pub fn render(plan: &ImportPlan, projects: &[Project], dry_run: bool) -> String {
    let everywhere: Vec<&Project> = projects.iter().chain(&plan.new_projects).collect();
    let mut out = String::new();
    for project in &everywhere {
        let mine: Vec<&Planned> = plan
            .imports
            .iter()
            .filter(|p| p.project == project.id)
            .collect();
        if mine.is_empty() {
            continue;
        }
        let is_new = plan.new_projects.iter().any(|n| n.id == project.id);
        let _ = if is_new {
            writeln!(out, "{} (new, {})", project.name, project.root.display())
        } else {
            writeln!(out, "{} (existing)", project.name)
        };
        let mut scopes: BTreeMap<String, usize> = BTreeMap::new();
        for p in &mine {
            *scopes
                .entry(scope_name(project, &p.session.scope))
                .or_default() += 1;
        }
        for (scope, count) in scopes {
            let _ = writeln!(out, "  {scope}  {count}");
        }
    }
    for label in LABELS {
        let group: Vec<&Skipped> = plan
            .skipped
            .iter()
            .filter(|s| label_of(&s.reason) == *label)
            .collect();
        if group.is_empty() {
            continue;
        }
        let _ = writeln!(out, "Skipped, {label}  {}", group.len());
        let folders: BTreeSet<&PathBuf> = group.iter().filter_map(|s| s.folder.as_ref()).collect();
        for folder in folders.iter().take(FOLDERS_SHOWN) {
            let _ = writeln!(out, "  {}", folder.display());
        }
        if folders.len() > FOLDERS_SHOWN {
            let _ = writeln!(out, "  …");
        }
    }
    let (verb, skip) = if dry_run {
        ("Would import", "skip")
    } else {
        ("Imported", "skipped")
    };
    let _ = write!(
        out,
        "{verb} {}, {skip} {}.",
        plan.imports.len(),
        plan.skipped.len()
    );
    out
}

/// The labels of the skip groups, in the order they are printed.
const LABELS: &[&str] = &[
    "scratch",
    "folder gone",
    "already in Partitur",
    "ran in Partitur",
    "copies",
    "empty",
    "unreadable",
];

fn label_of(reason: &SkipReason) -> &'static str {
    match reason {
        SkipReason::Scratch => "scratch",
        SkipReason::Gone => "folder gone",
        SkipReason::ImportedAlready => "already in Partitur",
        SkipReason::RanInPartitur => "ran in Partitur",
        SkipReason::Copy { .. } => "copies",
        SkipReason::Empty => "empty",
        SkipReason::Unreadable => "unreadable",
    }
}

fn scope_name(project: &Project, scope: &Scope) -> String {
    match scope {
        Scope::Project => "project".to_owned(),
        Scope::Repository(id) => project
            .repositories
            .iter()
            .find(|r| r.id == *id)
            .map_or_else(|| id.as_str().to_owned(), |r| r.name.clone()),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;
    use crate::ids::{BackendId, BackendSessionId, RepositoryId};
    use crate::import::ClaudeSession;
    use crate::project::Repository;
    use crate::session::Fold;
    use crate::testing::at;

    fn project(root: &str, repos: &[&str]) -> Project {
        Project {
            id: ProjectId::new(),
            root: at(root),
            name: root.rsplit('/').next().unwrap().to_owned(),
            repositories: repos
                .iter()
                .map(|path| {
                    let name = path.rsplit('/').next().unwrap().to_owned();
                    Repository {
                        id: RepositoryId::try_from(name.as_str()).unwrap(),
                        path: at(*path),
                        name,
                        instruction_files: vec![],
                        is_root: *path == root,
                    }
                })
                .collect(),
            instruction_files: vec![],
            closed: false,
            fold: Fold::Open,
        }
    }

    fn cand(id: &str, cwd: &str, created: u64) -> Candidate {
        Candidate {
            backend: BackendId::trusted("claude"),
            account: "/acc".into(),
            file: format!("/acc/{id}.jsonl").into(),
            session: ClaudeSession {
                id: BackendSessionId::new(id),
                cwd: cwd.into(),
                created_at: created,
                last_activity: created + 1,
                ai_title: None,
                custom_title: None,
                first_prompt: "hello".into(),
                branch: None,
                names_partitur: false,
                message_ids: BTreeSet::from([format!("m-{id}")]),
                records: vec![],
                images: vec![],
            },
        }
    }

    fn here(path: &str) -> (PathBuf, FolderFacts) {
        (
            path.into(),
            FolderFacts {
                exists: true,
                git_top: Some(path.into()),
                main_checkout: Some(path.into()),
            },
        )
    }

    fn plan_of(cands: Vec<Candidate>, ps: &[Project], new: Vec<Project>, f: &[&str]) -> ImportPlan {
        let facts = f.iter().map(|p| here(p)).collect();
        build_plan(cands, vec![], ps, new, &[], &facts, Path::new("/tmp"))
    }

    #[test]
    fn plan_places_against_new_projects_too() {
        let fresh = project("/w/new", &["/w/new"]);
        let plan = plan_of(
            vec![cand("a", "/w/new", 1)],
            &[],
            vec![fresh.clone()],
            &["/w/new"],
        );
        assert_eq!(plan.imports.len(), 1);
        assert_eq!(plan.imports[0].project, fresh.id);
        assert_eq!(
            plan.imports[0].session.backend_session,
            Some(BackendSessionId::new("a"))
        );
        assert!(plan.skipped.is_empty());
        assert_eq!(plan.new_projects, vec![fresh]);
    }

    #[test]
    fn new_projects_without_a_session_are_left_out() {
        let used = project("/w/new", &["/w/new"]);
        let unused = project("/w/scratchy", &["/w/scratchy"]);
        let mut skipped = cand("b", "/w/scratchy", 2);
        skipped.session.names_partitur = true;
        let plan = plan_of(
            vec![cand("a", "/w/new", 1), skipped],
            &[],
            vec![used.clone(), unused],
            &["/w/new", "/w/scratchy"],
        );
        assert_eq!(plan.new_projects, vec![used]);
        assert_eq!(plan.skipped[0].reason, SkipReason::RanInPartitur);
        assert!(!render(&plan, &[], true).contains("scratchy (new"));
    }

    #[test]
    fn unplaceable_becomes_gone() {
        let plan = plan_of(vec![cand("a", "/nowhere", 1)], &[], vec![], &[]);
        assert!(plan.imports.is_empty());
        assert_eq!(
            plan.skipped,
            vec![Skipped {
                file: "/acc/a.jsonl".into(),
                folder: Some("/nowhere".into()),
                reason: SkipReason::Gone,
            }]
        );
    }

    #[test]
    fn skip_reasons_and_unreadable_are_kept() {
        let unreadable = Skipped {
            file: "/acc/bad.jsonl".into(),
            folder: None,
            reason: SkipReason::Unreadable,
        };
        let plan = build_plan(
            vec![cand("a", "/tmp/x", 1)],
            vec![unreadable.clone()],
            &[],
            vec![],
            &[],
            &BTreeMap::new(),
            Path::new("/tmp"),
        );
        assert_eq!(plan.skipped[0], unreadable);
        assert_eq!(plan.skipped[1].reason, SkipReason::Scratch);
        assert!(plan.imports.is_empty());
    }

    #[test]
    fn imports_carry_records_and_images() {
        let mut c = cand("a", "/w/p", 1);
        c.session.images = vec![ImportedImage {
            name: "image-1.png".into(),
            mime: "image/png".into(),
            base64: "AA".into(),
        }];
        c.session.records = vec![TranscriptRecord::UserText("hi".into())];
        let ps = [project("/w/p", &["/w/p"])];
        let plan = plan_of(vec![c.clone()], &ps, vec![], &["/w/p"]);
        assert_eq!(plan.imports[0].images, c.session.images);
        assert_eq!(plan.imports[0].records, c.session.records);
    }

    #[test]
    fn imports_sorted_by_project_then_age() {
        let first = project("/w/one", &["/w/one"]);
        let second = project("/w/two", &["/w/two"]);
        let ps = [first.clone(), second.clone()];
        let plan = plan_of(
            vec![
                cand("c", "/w/two", 1),
                cand("b", "/w/one", 9),
                cand("a", "/w/one", 5),
            ],
            &ps,
            vec![],
            &["/w/one", "/w/two"],
        );
        let order: Vec<(&ProjectId, u64)> = plan
            .imports
            .iter()
            .map(|p| (&p.project, p.session.created_at))
            .collect();
        assert_eq!(order, vec![(&first.id, 5), (&first.id, 9), (&second.id, 1)]);
    }

    #[test]
    fn render_dry_run_summary() {
        let ps = vec![project("/w/iqip", &["/w/iqip/iqip-api"])];
        let plan = plan_of(
            vec![
                cand("a", "/w/iqip/iqip-api", 1),
                cand("b", "/w/iqip", 2),
                cand("c", "/tmp/s", 3),
            ],
            &ps,
            vec![],
            &["/w/iqip", "/w/iqip/iqip-api"],
        );
        assert_eq!(
            render(&plan, &ps, true),
            "iqip (existing)\n  iqip-api  1\n  project  1\nSkipped, scratch  1\n  /tmp/s\nWould import 2, skip 1."
        );
    }

    #[test]
    fn render_names_a_repository_by_its_name() {
        let mut p = project("/w/iqip", &["/w/iqip/api", "/w/iqip/web"]);
        p.repositories[0].name = "The API".into();
        p.repositories[1].name = "The Web".into();
        let plan = plan_of(
            vec![cand("a", "/w/iqip/api", 1)],
            std::slice::from_ref(&p),
            vec![],
            &["/w/iqip/api"],
        );
        assert!(render(&plan, &[p], true).contains("\n  The API  1\n"));
    }

    #[test]
    fn render_names_new_projects_and_real_run() {
        let fresh = project("/w/new", &["/w/new"]);
        let plan = plan_of(vec![cand("a", "/w/new", 1)], &[], vec![fresh], &["/w/new"]);
        assert_eq!(
            render(&plan, &[], false),
            "new (new, /w/new)\n  project  1\nImported 1, skipped 0."
        );
    }

    #[test]
    fn render_names_every_reason() {
        let reasons = [
            (SkipReason::Scratch, "scratch"),
            (SkipReason::Gone, "folder gone"),
            (SkipReason::ImportedAlready, "already in Partitur"),
            (SkipReason::RanInPartitur, "ran in Partitur"),
            (
                SkipReason::Copy {
                    of: BackendSessionId::new("x"),
                },
                "copies",
            ),
            (SkipReason::Empty, "empty"),
            (SkipReason::Unreadable, "unreadable"),
        ];
        let plan = ImportPlan {
            new_projects: vec![],
            imports: vec![],
            skipped: reasons
                .iter()
                .map(|(reason, _)| Skipped {
                    file: "/f".into(),
                    folder: None,
                    reason: reason.clone(),
                })
                .collect(),
        };
        let text = render(&plan, &[], true);
        for (n, (_, label)) in reasons.iter().enumerate() {
            assert_eq!(
                text.lines().nth(n).unwrap(),
                format!("Skipped, {label}  1"),
                "{text}"
            );
        }
        assert!(text.ends_with("Would import 0, skip 7."));
    }

    #[test]
    fn render_lists_at_most_five_folders() {
        let skipped = |n: usize, file: usize| Skipped {
            file: format!("/f{file}").into(),
            folder: Some(format!("/tmp/d{n}").into()),
            reason: SkipReason::Scratch,
        };
        let mut all: Vec<Skipped> = (0..6).map(|n| skipped(n, n)).collect();
        all.push(skipped(0, 9));
        let plan = ImportPlan {
            new_projects: vec![],
            imports: vec![],
            skipped: all,
        };
        assert_eq!(
            render(&plan, &[], true),
            "Skipped, scratch  7\n  /tmp/d0\n  /tmp/d1\n  /tmp/d2\n  /tmp/d3\n  /tmp/d4\n  …\nWould import 0, skip 7."
        );
        let five = ImportPlan {
            skipped: plan.skipped.iter().take(5).cloned().collect(),
            ..plan
        };
        assert!(!render(&five, &[], true).contains('…'));
    }
}
