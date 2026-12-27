//! The port Partitur reads the file system through, and the vocabulary it speaks.
//!
//! [`Files`] is a command port like [`Git`](crate::Git): [`Files::query`] queues a request of
//! [`FilesQuery`]s, which only read but for three kinds, and returns at once. Every query of the
//! request runs, and the outcome arrives later as one [`FilesEvent`] naming the same request, with
//! one answer per query in order, so the core never waits on the disk.
//!
//! A [`FilesQuery::Scan`] lists what a project folder holds: its canonical path, which of the
//! [`SCAN_ENTRIES`] it holds, and, unless it holds `.git` itself, every child folder with the
//! entries it holds. Which of them are repositories is the core's to decide. A
//! [`FilesQuery::Read`] reads a whole text file, a missing file being no error and one that is
//! not UTF-8 failing with the conversion's message, and a
//! [`FilesQuery::Resolve`] tells for each path where it resolves to, whether it is a symbolic
//! link and whether anything is there at all. A [`FilesQuery::Settings`] reads the `settings.toml`
//! of a project from the data folder; it may write, since a project without the file gets the
//! commented template written there, as the store has always done when it first read them. A
//! [`FilesQuery::KeepImage`] copies a picture an agent shows into its session's attachment folder,
//! so that it can be shown again once the original changed or is gone. A [`FilesQuery::Folders`]
//! lists the folders in a folder, for the user to pick one. A picture on another machine than that
//! folder is kept in two steps: [`FilesQuery::ReadImage`] there, and [`FilesQuery::StoreImage`]
//! where the folder is.
//!
//! Requests and events travel between machines. A path travels as its bare text and is read as
//! the reading machine's own, which is right for a request on the machine that runs it. The one
//! who reads an event from another machine puts its paths there with [`FilesEvent::placed_on`].

use std::fmt;
use std::path::PathBuf;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use thiserror::Error;

use crate::host::NotConnected;
use crate::ids::ProjectId;
use crate::machine_path::{Machine, MachinePath, WrongMachine, stored};
use crate::project::placed;
use crate::settings::ProjectSettings;

/// The entries a [`FilesQuery::Scan`] looks for in the project folder and in each child
/// folder: the git entry, a folder or a file as in a linked worktree, and the agent
/// instruction files.
pub const SCAN_ENTRIES: [&str; 3] = [".git", "AGENTS.md", "CLAUDE.md"];

/// How many folders a [`FilesQuery::Folders`] lists at most.
pub const FOLDERS_LIMIT: usize = 1000;

/// A command port to the file system, like [`Git`](crate::Git): [`query`](Self::query) queues
/// a request and returns at once; the outcome arrives later as one [`FilesEvent`] naming the
/// same `request`.
pub trait Files: Send {
    /// Queues `queries`. All of them run; [`FilesEvent::Answered`] carries one answer per
    /// query, in order. A request that cannot run is answered all the same, with
    /// [`FilesError::Unavailable`] for each query.
    fn query(&self, request: FilesRequestId, queries: Vec<FilesQuery>);
}

/// Correlates a request queued through the [`Files`] port with the event that answers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct FilesRequestId(pub u64);

impl fmt::Display for FilesRequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "files-{}", self.0)
    }
}

/// A question about the file system. Every query only reads, but for
/// [`Settings`](Self::Settings), which writes the commented template for a project that has no
/// `settings.toml` yet, and [`KeepImage`](Self::KeepImage) and
/// [`StoreImage`](Self::StoreImage), which write a copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilesQuery {
    /// What the project folder at this path holds, answered with [`FilesAnswer::Scanned`].
    Scan(#[serde(with = "stored")] MachinePath),
    /// The whole text file at this path, answered with [`FilesAnswer::Read`].
    Read(#[serde(with = "stored")] MachinePath),
    /// The folders in the folder at this path, answered with [`FilesAnswer::Folders`].
    Folders(#[serde(with = "stored")] MachinePath),
    /// Where each of these paths resolves to, answered with [`FilesAnswer::Resolved`].
    Resolve(#[serde(with = "stored::list")] Vec<MachinePath>),
    /// The settings of this project from its `settings.toml`, answered with
    /// [`FilesAnswer::Settings`]. A project without the file gets the commented template
    /// written and the defaults.
    Settings(ProjectId),
    /// A copy of the picture file `source` in the attachment folder `dir`, which is created
    /// when it is missing, answered with [`FilesAnswer::ImageKept`]. Only a PNG, JPEG, GIF or
    /// WebP file of at most 50 MB that can be decoded is copied; any other is
    /// [`FilesError::Image`], and nothing is written.
    KeepImage {
        /// The picture to copy.
        #[serde(with = "stored")]
        source: MachinePath,
        /// The session's attachment folder.
        dir: PathBuf,
    },
    /// The content of the picture file at this path, answered with
    /// [`FilesAnswer::ImageRead`]: the first half of [`KeepImage`](Self::KeepImage), for a
    /// picture on another machine than its attachment folder. A folder, a file over 50 MB and
    /// a file that cannot be read are [`FilesError::Image`]; whether it is a picture is for
    /// [`StoreImage`](Self::StoreImage) to check.
    ReadImage(#[serde(with = "stored")] MachinePath),
    /// The second half of [`KeepImage`](Self::KeepImage): a copy of `picture` in the
    /// attachment folder `dir`, checked and answered as a kept picture is. `source` is only
    /// the name the picture came under, on whatever machine it is; nothing is read from it.
    StoreImage {
        /// The file the picture was read from.
        #[serde(with = "stored")]
        source: MachinePath,
        /// The session's attachment folder.
        dir: PathBuf,
        /// What was read from `source`.
        picture: PictureBytes,
    },
}

impl FilesQuery {
    /// Every path on a machine this query names; an attachment folder, always this
    /// computer's, is not one.
    pub fn paths(&self) -> impl Iterator<Item = &MachinePath> {
        let paths = match self {
            Self::Scan(path)
            | Self::Read(path)
            | Self::Folders(path)
            | Self::ReadImage(path)
            | Self::KeepImage { source: path, .. }
            | Self::StoreImage { source: path, .. } => std::slice::from_ref(path),
            Self::Resolve(paths) => paths,
            Self::Settings(_) => &[],
        };
        paths.iter()
    }
}

/// A picture file's content, as read and not yet checked. It travels as base64, and its
/// `Debug` text names only its length.
#[derive(Clone, PartialEq, Eq)]
pub struct PictureBytes(Vec<u8>);

impl PictureBytes {
    /// Wraps the content of a picture file.
    #[must_use]
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// The content.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for PictureBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PictureBytes({} bytes)", self.0.len())
    }
}

impl Serialize for PictureBytes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&BASE64.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for PictureBytes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        BASE64.decode(text).map(Self).map_err(de::Error::custom)
    }
}

/// The answer to one [`FilesQuery`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilesAnswer {
    /// What a [`FilesQuery::Scan`] found.
    Scanned(ProjectListing),
    /// The text of a [`FilesQuery::Read`], `None` when there is no such file.
    Read(Option<String>),
    /// What a [`FilesQuery::Folders`] found.
    Folders(Subfolders),
    /// One fact per path of a [`FilesQuery::Resolve`], in order.
    Resolved(Vec<ResolvedPath>),
    /// The settings a [`FilesQuery::Settings`] read.
    Settings(ProjectSettings),
    /// The name of the copy a [`FilesQuery::KeepImage`] or [`FilesQuery::StoreImage`] made
    /// in the attachment folder.
    ImageKept(PathBuf),
    /// The content a [`FilesQuery::ReadImage`] read.
    ImageRead(PictureBytes),
}

/// What a project folder holds, as a [`FilesQuery::Scan`] found it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectListing {
    /// The folder's canonical path.
    #[serde(with = "stored")]
    pub root: MachinePath,
    /// Which of the [`SCAN_ENTRIES`] the folder holds, in that order.
    pub entries: Vec<String>,
    /// Every child folder, in no particular order, hidden ones included; none when the
    /// folder holds `.git`, since a repository's children are not searched. A child that
    /// cannot be inspected is listed as holding nothing.
    pub children: Vec<FolderListing>,
}

/// A child folder of a [`ProjectListing`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderListing {
    /// The child's path: the listing's root joined with its name.
    #[serde(with = "stored")]
    pub path: MachinePath,
    /// Which of the [`SCAN_ENTRIES`] it holds, in that order.
    pub entries: Vec<String>,
}

/// The folders in a folder, as a [`FilesQuery::Folders`] found them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subfolders {
    /// The folder, as it was asked about.
    #[serde(with = "stored")]
    pub folder: MachinePath,
    /// The folders in it, by name.
    pub folders: Vec<Subfolder>,
    /// Whether there are more than are listed.
    pub more: bool,
}

/// A folder of a [`Subfolders`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subfolder {
    /// The folder.
    #[serde(with = "stored")]
    pub path: MachinePath,
    /// Whether it holds `.git`, a folder or a file.
    pub git: bool,
}

impl Subfolders {
    /// The listing of `folder`, which holds the folders `found`: by name, without regard to case,
    /// and at most [`FOLDERS_LIMIT`] of them. One whose name starts with a dot is left out, and so
    /// is one whose name is not text, which could be neither sent nor typed. `git` tells of each
    /// one that is listed whether it holds `.git`.
    ///
    /// ```
    /// use partitur_core::{MachinePath, Subfolders};
    ///
    /// let work = MachinePath::local("/work");
    /// let found = ["shop", ".cache", "Api"].map(|name| work.join(name));
    ///
    /// let listing = Subfolders::of(work, found.into(), |folder| {
    ///     folder.file_name() == Some("shop".as_ref())
    /// });
    ///
    /// let names: Vec<_> = listing.folders.iter().filter_map(|each|
    /// each.path.file_name()).collect(); assert_eq!(names, ["Api", "shop"]);
    /// assert!(listing.folders[1].git); assert!(!listing.more);
    /// ```
    #[must_use]
    pub fn of(
        folder: MachinePath,
        found: Vec<MachinePath>,
        git: impl Fn(&MachinePath) -> bool,
    ) -> Self {
        let mut named: Vec<(String, MachinePath)> = found
            .into_iter()
            .filter_map(|path| {
                let name = path.file_name()?.to_str()?;
                (!name.starts_with('.')).then(|| (name.to_owned(), path.clone()))
            })
            .collect();
        named.sort_by_cached_key(|(name, _)| (name.to_lowercase(), name.clone()));
        let more = named.len() > FOLDERS_LIMIT;
        let folders = named.into_iter().take(FOLDERS_LIMIT);
        let folders = folders.map(|(_, path)| Subfolder {
            git: git(&path),
            path,
        });
        Self {
            folder,
            folders: folders.collect(),
            more,
        }
    }

    /// The listing with its paths on `machine`, wherever they were.
    #[must_use]
    fn placed_on(self, machine: &Machine) -> Self {
        let Self {
            folder,
            folders,
            more,
        } = self;
        let folders = folders.into_iter().map(|each| Subfolder {
            path: placed(&each.path, machine),
            git: each.git,
        });
        Self {
            folder: placed(&folder, machine),
            folders: folders.collect(),
            more,
        }
    }
}

/// What a [`FilesQuery::Resolve`] learnt about one path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedPath {
    /// The path as it was asked about.
    #[serde(with = "stored")]
    pub given: MachinePath,
    /// Its canonical form, with every symbolic link resolved; `None` when it cannot be
    /// resolved, as when it does not exist.
    #[serde(with = "stored::option")]
    pub canonical: Option<MachinePath>,
    /// Whether the path itself is a symbolic link.
    pub is_symlink: bool,
    /// Whether anything is at the path itself, without following a symbolic link there: a
    /// link that leads nowhere is present, a path below a missing folder is not.
    pub present: bool,
}

/// The outcome of one request queued through [`Files`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilesEvent {
    /// The answers to a [`Files::query`] request, one per query, in order.
    Answered {
        /// The request being answered.
        request: FilesRequestId,
        /// One answer or error per query.
        answers: Vec<Result<FilesAnswer, FilesError>>,
    },
}

impl FilesEvent {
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
        }
    }
}

impl FilesAnswer {
    /// The answer with its paths on `machine`, wherever they were.
    #[must_use]
    fn placed_on(self, machine: &Machine) -> Self {
        match self {
            Self::Scanned(listing) => Self::Scanned(listing.placed_on(machine)),
            Self::Folders(listing) => Self::Folders(listing.placed_on(machine)),
            Self::Resolved(paths) => Self::Resolved(
                paths
                    .into_iter()
                    .map(|path| path.placed_on(machine))
                    .collect(),
            ),
            answer @ (Self::Read(_)
            | Self::Settings(_)
            | Self::ImageKept(_)
            | Self::ImageRead(_)) => answer,
        }
    }
}

impl ProjectListing {
    /// The listing with its folder and child folders on `machine`, wherever they were.
    #[must_use]
    fn placed_on(self, machine: &Machine) -> Self {
        let Self {
            root,
            entries,
            children,
        } = self;
        let children = children
            .into_iter()
            .map(|child| {
                let FolderListing { path, entries } = child;
                FolderListing {
                    path: placed(&path, machine),
                    entries,
                }
            })
            .collect();
        Self {
            root: placed(&root, machine),
            entries,
            children,
        }
    }
}

impl ResolvedPath {
    /// The fact with both its paths on `machine`, wherever they were.
    #[must_use]
    fn placed_on(self, machine: &Machine) -> Self {
        let Self {
            given,
            canonical,
            is_symlink,
            present,
        } = self;
        Self {
            given: placed(&given, machine),
            canonical: canonical.map(|path| placed(&path, machine)),
            is_symlink,
            present,
        }
    }
}

impl FilesError {
    /// The error with its path, if it names one, on `machine`.
    #[must_use]
    fn placed_on(self, machine: &Machine) -> Self {
        match self {
            Self::NotADirectory { path } => Self::NotADirectory {
                path: placed(&path, machine),
            },
            Self::Io { path, message } => Self::Io {
                path: placed(&path, machine),
                message,
            },
            Self::WrongMachine(wrong) => Self::WrongMachine(wrong.placed_on(machine)),
            error @ (Self::NotConnected(_)
            | Self::Settings(_)
            | Self::Image(_)
            | Self::Unavailable(_)) => error,
        }
    }
}

/// ` on ` and the host `path` is on, and nothing for a path on this computer.
fn on_host(path: &MachinePath) -> String {
    match path.machine() {
        Machine::Local => String::new(),
        Machine::Host(host) => format!(" on {host}"),
    }
}

/// Why a query failed. The text of one that names a path names the host it is on, if any.
#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
#[non_exhaustive]
pub enum FilesError {
    /// The path does not exist or is not a directory.
    #[error("{} is not a directory{}", path.display(), on_host(path))]
    NotADirectory {
        /// The path that was expected to be a directory.
        #[serde(with = "stored")]
        path: MachinePath,
    },
    /// Reading the file system failed.
    #[error("cannot read {}{}: {message}", path.display(), on_host(path))]
    Io {
        /// The path being read.
        #[serde(with = "stored")]
        path: MachinePath,
        /// What the operating system reported.
        message: String,
    },
    /// A path of the query is on another machine than the port reads.
    #[error(transparent)]
    WrongMachine(#[from] WrongMachine),
    /// A path of the query is on a host that is not connected.
    #[error(transparent)]
    NotConnected(#[from] NotConnected),
    /// The project's settings could not be read or are invalid; the text says why.
    #[error("{0}")]
    Settings(String),
    /// A picture could not be kept; the text names it and says why.
    #[error("{0}")]
    Image(String),
    /// The port could not run the request.
    #[error("the file system is unavailable: {0}")]
    Unavailable(String),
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
    use crate::ids::RepositoryId;
    use crate::machine_path::Machine;
    use crate::settings::{Level, RepositorySettings, SettingsLayer};
    use crate::testing::{at, at_host};

    #[test]
    fn a_request_is_named_after_its_number() {
        assert_eq!(FilesRequestId(7).to_string(), "files-7");
    }

    #[test]
    fn errors_read_as_the_project_errors_did() {
        let path = at("/work");
        assert_eq!(
            FilesError::NotADirectory { path: path.clone() }.to_string(),
            "/work is not a directory"
        );
        assert_eq!(
            FilesError::Io {
                path,
                message: "denied".into()
            }
            .to_string(),
            "cannot read /work: denied"
        );
        let path = at_host("host", "/work");
        assert_eq!(
            FilesError::NotADirectory { path: path.clone() }.to_string(),
            "/work is not a directory on host"
        );
        let message = "denied".into();
        assert_eq!(
            FilesError::Io { path, message }.to_string(),
            "cannot read /work on host: denied"
        );
        assert_eq!(FilesError::Settings("bad".into()).to_string(), "bad");
        assert_eq!(
            FilesError::Unavailable("gone".into()).to_string(),
            "the file system is unavailable: gone"
        );
    }

    /// Makes a path from its text, on this computer or on a host.
    type Place = fn(&str) -> MachinePath;

    /// Settings that set every key, at every level.
    fn settings() -> ProjectSettings {
        let list = |values: &[&str]| values.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>();
        let mut project = SettingsLayer::default();
        let level = Level::Project;
        project
            .set(level, "worktree_path", "~/{repo}/{branch}")
            .unwrap();
        project
            .set(level, "link_opener", "firefox --new-tab")
            .unwrap();
        project
            .set(level, "file_opener", "code -g {path}:{line}")
            .unwrap();
        project
            .set(level, "command_check_model", "claude/haiku")
            .unwrap();
        project
            .set_list(level, "notify", &list(&["idle", "gate"]))
            .unwrap();
        project
            .set_list(level, "allowed_commands", &list(&["cargo test *"]))
            .unwrap();
        project
            .set_list(level, "backends", &list(&["claude"]))
            .unwrap();
        project
            .set_list(level, "models", &list(&["claude/opus"]))
            .unwrap();
        let mut repository = RepositorySettings::default();
        repository
            .layer
            .set(Level::Repository, "link_opener", "lynx")
            .unwrap();
        repository
            .folders
            .insert("services".into(), SettingsLayer::default());
        ProjectSettings {
            project,
            repositories: [(RepositoryId::try_from("api").unwrap(), repository)].into(),
        }
    }

    fn listing(place: Place) -> ProjectListing {
        ProjectListing {
            root: place("/w"),
            entries: vec!["AGENTS.md".into()],
            children: vec![FolderListing {
                path: place("/w/a"),
                entries: vec![".git".into()],
            }],
        }
    }

    /// One answer of each kind, its paths made by `place`. Each kind names the next in an
    /// exhaustive `match`, so a new one does not compile until it is listed.
    fn every_answer(place: Place) -> Vec<FilesAnswer> {
        let first = FilesAnswer::Scanned(listing(place));
        std::iter::successors(Some(first), |answer| match answer {
            FilesAnswer::Scanned(_) => Some(FilesAnswer::Read(Some("rules".into()))),
            FilesAnswer::Read(_) => Some(FilesAnswer::Folders(Subfolders {
                folder: place("/w"),
                folders: vec![Subfolder {
                    path: place("/w/a"),
                    git: true,
                }],
                more: true,
            })),
            FilesAnswer::Folders(_) => Some(FilesAnswer::Resolved(vec![
                ResolvedPath {
                    given: place("/w/link"),
                    canonical: Some(place("/w/real")),
                    is_symlink: true,
                    present: true,
                },
                ResolvedPath {
                    given: place("/w/gone"),
                    canonical: None,
                    is_symlink: false,
                    present: false,
                },
            ])),
            FilesAnswer::Resolved(_) => Some(FilesAnswer::Settings(settings())),
            FilesAnswer::Settings(_) => Some(FilesAnswer::ImageKept("1-shot.png".into())),
            FilesAnswer::ImageKept(_) => {
                Some(FilesAnswer::ImageRead(PictureBytes::new(vec![0, 1, 255])))
            }
            FilesAnswer::ImageRead(_) => None,
        })
        .collect()
    }

    /// One error of each kind, as [`every_answer`] lists the answers.
    fn every_error(place: Place) -> Vec<FilesError> {
        let first = FilesError::NotADirectory { path: place("/w") };
        std::iter::successors(Some(first), |error| match error {
            FilesError::NotADirectory { .. } => Some(FilesError::Io {
                path: place("/w/a"),
                message: "denied".into(),
            }),
            FilesError::Io { .. } => Some(FilesError::WrongMachine(WrongMachine {
                path: place("/w/b"),
                asked: Machine::Host(crate::testing::host("mac")),
            })),
            FilesError::WrongMachine(_) => Some(FilesError::NotConnected(NotConnected(
                crate::testing::host("mac"),
            ))),
            FilesError::NotConnected(_) => Some(FilesError::Settings("bad".into())),
            FilesError::Settings(_) => Some(FilesError::Image("no picture".into())),
            FilesError::Image(_) => Some(FilesError::Unavailable("gone".into())),
            FilesError::Unavailable(_) => None,
        })
        .collect()
    }

    fn every_event(place: Place) -> FilesEvent {
        FilesEvent::Answered {
            request: FilesRequestId(1),
            answers: every_answer(place)
                .into_iter()
                .map(Ok)
                .chain(every_error(place).into_iter().map(Err))
                .collect(),
        }
    }

    #[test]
    fn every_files_event_survives_the_wire() {
        let the_host = Machine::Host(crate::testing::host("host"));

        let sent = serde_json::to_string(&every_event(|path| at(path))).unwrap();
        let read: FilesEvent = serde_json::from_str(&sent).unwrap();

        assert_eq!(
            read.placed_on(&the_host),
            every_event(|path| at_host("host", path))
        );
    }

    /// One query of each kind, listed as [`every_answer`] lists the answers.
    fn every_query() -> Vec<FilesQuery> {
        std::iter::successors(Some(FilesQuery::Scan(at("/1"))), |query| match query {
            FilesQuery::Scan(_) => Some(FilesQuery::Read(at("/2"))),
            FilesQuery::Read(_) => Some(FilesQuery::Folders(at("/8"))),
            FilesQuery::Folders(_) => Some(FilesQuery::Resolve(vec![at("/3"), at("/4")])),
            FilesQuery::Resolve(_) => Some(FilesQuery::Settings(ProjectId::new())),
            FilesQuery::Settings(_) => Some(FilesQuery::KeepImage {
                source: at("/5"),
                dir: "/kept".into(),
            }),
            FilesQuery::KeepImage { .. } => Some(FilesQuery::ReadImage(at("/6"))),
            FilesQuery::ReadImage(_) => Some(FilesQuery::StoreImage {
                source: at("/7"),
                dir: "/kept".into(),
                picture: PictureBytes::new(vec![9]),
            }),
            FilesQuery::StoreImage { .. } => None,
        })
        .collect()
    }

    #[test]
    fn every_request_survives_the_wire() {
        let queries = every_query();

        let sent = serde_json::to_string(&(FilesRequestId(3), &queries)).unwrap();
        let read: (FilesRequestId, Vec<FilesQuery>) = serde_json::from_str(&sent).unwrap();

        assert_eq!(read, (FilesRequestId(3), queries));
    }

    #[test]
    fn a_request_names_all_its_paths() {
        let paths: Vec<Vec<MachinePath>> = every_query()
            .iter()
            .map(|query| query.paths().cloned().collect())
            .collect();

        let expected: [&[&str]; 8] = [
            &["/1"],
            &["/2"],
            &["/8"],
            &["/3", "/4"],
            &[],
            &["/5"],
            &["/6"],
            &["/7"],
        ];
        assert_eq!(
            paths,
            expected.map(|paths| paths.iter().map(at).collect::<Vec<_>>())
        );
    }

    fn names(listing: &Subfolders) -> Vec<String> {
        let folders = listing.folders.iter();
        folders
            .map(|each| {
                each.path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    }

    #[test]
    fn folders_are_listed_by_name_without_regard_to_case() {
        let work = at_host("host", "/w");
        let found = ["b", "C", "a", "B", ".git", ".cache"].map(|name| work.join(name));

        let listing = Subfolders::of(work.clone(), found.into(), |path| {
            path.file_name().unwrap() == "C"
        });

        assert_eq!(listing.folder, work);
        assert_eq!(names(&listing), ["a", "B", "b", "C"]);
        let git: Vec<_> = listing.folders.iter().map(|each| each.git).collect();
        assert_eq!(git, [false, false, false, true]);
        assert!(!listing.more);
    }

    #[test]
    fn only_so_many_folders_are_listed() {
        let work = at("/w");
        let many = |count: usize| (0..count).map(|n| work.join(format!("{n:04}"))).collect();
        let asked = std::cell::Cell::new(0);
        let git = |_: &MachinePath| {
            asked.set(asked.get() + 1);
            false
        };

        let all = Subfolders::of(work.clone(), many(FOLDERS_LIMIT), git);
        assert_eq!((all.folders.len(), all.more), (1000, false));

        asked.set(0);
        let cut = Subfolders::of(work.clone(), many(FOLDERS_LIMIT + 1), git);
        assert_eq!((cut.folders.len(), cut.more), (1000, true));
        assert_eq!(names(&cut).last().unwrap(), "0999");
        assert_eq!(asked.get(), 1000, "only what is listed is looked into");
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_whose_name_is_not_text_is_left_out() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let work = at("/w");
        let found = vec![work.join(OsStr::from_bytes(b"\xff")), work.join("a\nb")];

        let listing = Subfolders::of(work, found, |_| false);

        assert_eq!(names(&listing), ["a\nb"]);
        assert!(serde_json::to_string(&FilesAnswer::Folders(listing)).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_path_that_is_not_text_is_not_sent_changed() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let odd = at(OsStr::from_bytes(b"/w/\xff"));

        assert!(serde_json::to_string(&FilesQuery::Scan(odd)).is_err());
    }

    #[test]
    fn a_picture_prints_its_length_only() {
        let picture = PictureBytes::new(vec![1, 2, 3]);

        assert_eq!(format!("{picture:?}"), "PictureBytes(3 bytes)");
        assert_eq!(picture.as_bytes(), [1, 2, 3]);
    }

    #[test]
    fn a_picture_travels_as_base64() {
        let picture = PictureBytes::new(vec![1, 2, 3]);

        let sent = serde_json::to_string(&picture).unwrap();

        assert_eq!(sent, r#""AQID""#);
        assert_eq!(
            serde_json::from_str::<PictureBytes>(&sent).unwrap(),
            picture
        );
        assert!(serde_json::from_str::<PictureBytes>(r#""not base64""#).is_err());
    }
}
