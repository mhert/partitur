//! Opening a folder as a project, in the background.
//!
//! Opening a folder asks the files port to scan it and to resolve the folder of every project
//! already known on the same machine, and returns at once. Until the project is ready the tree
//! shows the folder as opening, by its name. A folder picked again while it is being opened
//! asks nothing more.
//!
//! When the scan arrives, a project whose folder is the scanned one, as stored or as resolved,
//! is rescanned and reopened with its id and sessions. Any other folder becomes a new project,
//! which is first given an id, and then has its `settings.toml` read through the same port; it
//! joins the tree, and the project list is saved, once the settings arrive. A scan that finds
//! the folder of a project still waiting for its settings leaves that one to finish. A scan
//! that failed ends the opening with its error, and an answer to no opening is dropped.
//!
//! The openings draw the id of each request from [`Ids`], and the id of a new project too, and
//! return the request as a [`FilesAsk`], which the router sends to the port. Taking an answer in
//! returns what the opening found: a known project to reopen with the scan, or a new project to
//! add with its settings; the router changes the project list and saves it.

use super::FilesAnswers;
use super::files_ask::FilesAsk;
use super::ids::{FilesOwner, Ids};
use crate::files::{
    FilesAnswer, FilesError, FilesQuery, FilesRequestId, ProjectListing, ResolvedPath,
};
use crate::ids::ProjectId;
use crate::machine_path::MachinePath;
use crate::project::{Project, discover_project_as, display_name};
use crate::settings::ProjectSettings;
use crate::view_model::OpeningNode;

/// A folder being opened as a project, waiting for the files port.
#[derive(Debug)]
struct Opening {
    /// The request in flight.
    request: FilesRequestId,
    /// The folder as it was picked.
    folder: MachinePath,
    /// What the request asked for.
    stage: Stage,
}

/// What the request of an [`Opening`] asked for.
#[derive(Debug)]
enum Stage {
    /// The folder is being scanned, and the folders of these projects, the known ones of its
    /// machine, resolved, in order.
    Scanning { known: Vec<ProjectId> },
    /// The new project was found and its settings are being read.
    Reading { project: Project },
}

/// What an opening that took its answer in asks the router to do.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::large_enum_variant,
    reason = "an effect lives only from the answer to the router, one or two at a time, so a box \
              would only add a step"
)]
pub(super) enum OpeningEffect {
    /// Send this request to the files port.
    Ask(FilesAsk),
    /// Rescan the known project with the listing, open it again, and save the project list.
    /// The router then reads the project's settings page and reports the project as the one
    /// the opening ended with.
    Reopen {
        /// The project found again.
        project: ProjectId,
        /// What the scan of its folder found.
        listing: ProjectListing,
    },
    /// Add the new project with its settings, and save the project list. The router then reads
    /// the project's settings page and reports the project as the one the opening ended with.
    Add {
        /// The project found.
        project: Project,
        /// Its settings, or why they cannot be used.
        settings: Result<ProjectSettings, String>,
    },
}

/// The folders being opened as projects, in the order they were picked.
#[derive(Debug, Default)]
pub(super) struct Openings {
    /// The openings waiting for the files port.
    openings: Vec<Opening>,
}

impl Openings {
    /// Starts opening the folder `root` as a project, `projects` being the ones known. Returns
    /// the request that scans the folder and resolves the folder of each project on the same
    /// machine, under the next files id drawn for the openings, or `None`, drawing no id, when
    /// the folder is being opened already.
    pub(super) fn open(
        &mut self,
        root: &MachinePath,
        projects: &[Project],
        ids: &mut Ids,
    ) -> Option<FilesAsk> {
        if self.openings.iter().any(|opening| opening.folder == *root) {
            return None;
        }
        let (known, roots) = projects
            .iter()
            .filter(|project| project.root.machine() == root.machine())
            .map(|project| (project.id.clone(), project.root.clone()))
            .unzip();
        let request = ids.files(FilesOwner::Opening);
        self.openings.push(Opening {
            request,
            folder: root.clone(),
            stage: Stage::Scanning { known },
        });
        Some(FilesAsk {
            request,
            queries: vec![FilesQuery::Scan(root.clone()), FilesQuery::Resolve(roots)],
        })
    }

    /// Takes the `answers` to `request` when a folder is being opened under it, `projects`
    /// being the ones known, and returns what to do: the scan of a known project's folder
    /// reopens it, the scan of a new folder asks for the settings of the project found there,
    /// drawing its id and then the files id, and the settings add it. A scan that finds the
    /// folder of a project still waiting for its settings, or an answer to no opening, returns
    /// nothing.
    ///
    /// # Errors
    ///
    /// Returns the [`FilesError`] of a scan that failed, or [`FilesError::Unavailable`] when
    /// the scan was not answered; the folder is no longer being opened then.
    pub(super) fn answered(
        &mut self,
        request: FilesRequestId,
        answers: FilesAnswers,
        projects: &[Project],
        ids: &mut Ids,
    ) -> Result<Vec<OpeningEffect>, FilesError> {
        let Some(at) = self
            .openings
            .iter()
            .position(|opening| opening.request == request)
        else {
            return Ok(Vec::new());
        };
        let opening = self.openings.remove(at);
        let mut answers = answers.into_iter();
        match opening.stage {
            Stage::Scanning { known } => {
                let scanned = match answers.next() {
                    Some(Ok(FilesAnswer::Scanned(listing))) => listing,
                    Some(Err(error)) => return Err(error),
                    _ => return Err(unanswered()),
                };
                let resolved = match answers.next() {
                    Some(Ok(FilesAnswer::Resolved(resolved))) => resolved,
                    _ => Vec::new(),
                };
                Ok(self.scanned(opening.folder, &known, &resolved, scanned, projects, ids))
            }
            Stage::Reading { project } => Ok(vec![OpeningEffect::Add {
                project,
                settings: read_settings_answer(answers.next()),
            }]),
        }
    }

    /// The folders being opened, for the tree.
    pub(super) fn nodes(&self) -> Vec<OpeningNode> {
        self.openings
            .iter()
            .map(|opening| OpeningNode {
                name: display_name(&opening.folder),
                folder: opening.folder.clone(),
            })
            .collect()
    }

    /// Takes the scan `listing` of `folder`, with the folders of the `known` projects
    /// `resolved` in order: reopens the project of `projects` it found again, or asks for the
    /// settings of the new one.
    fn scanned(
        &mut self,
        folder: MachinePath,
        known: &[ProjectId],
        resolved: &[ResolvedPath],
        listing: ProjectListing,
        projects: &[Project],
        ids: &mut Ids,
    ) -> Vec<OpeningEffect> {
        let resolves_to_root = |project: &Project| {
            project.root == listing.root
                || known.iter().zip(resolved).any(|(id, resolved)| {
                    id == &project.id && resolved.canonical.as_ref() == Some(&listing.root)
                })
        };
        if let Some(project) = projects.iter().find(|project| resolves_to_root(project)) {
            return vec![OpeningEffect::Reopen {
                project: project.id.clone(),
                listing,
            }];
        }
        let reading = self.openings.iter().any(|opening| {
            matches!(&opening.stage, Stage::Reading { project } if project.root == listing.root)
        });
        if reading {
            return Vec::new();
        }
        let project = discover_project_as(ids.project(), &listing);
        let request = ids.files(FilesOwner::Opening);
        let ask = FilesAsk {
            request,
            queries: vec![FilesQuery::Settings(project.id.clone())],
        };
        self.openings.push(Opening {
            request,
            folder,
            stage: Stage::Reading { project },
        });
        vec![OpeningEffect::Ask(ask)]
    }
}

/// The settings a [`FilesQuery::Settings`] answered, or why they cannot be used, as the app
/// keeps them.
fn read_settings_answer(
    answer: Option<Result<FilesAnswer, FilesError>>,
) -> Result<ProjectSettings, String> {
    match answer {
        Some(Ok(FilesAnswer::Settings(settings))) => Ok(settings),
        Some(Err(error)) => Err(error.to_string()),
        _ => Err("the settings were not answered".into()),
    }
}

/// The error of an answer that does not answer what was asked, which only a broken port
/// gives.
fn unanswered() -> FilesError {
    FilesError::Unavailable("the scan was not answered".into())
}

#[cfg(test)]
mod tests;
