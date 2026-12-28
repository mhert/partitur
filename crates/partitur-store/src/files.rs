//! The [`Files`] command port over the local file system.
//!
//! [`DiskFiles`] answers every request on a thread of its own, named after the request
//! (`files-<n>`), so a slow folder, such as one on a network mount, never holds up another
//! request and the caller never waits on the disk. The thread runs the request's queries one
//! after the other and sends its one [`FilesEvent`] to the receiver [`DiskFiles::start`]
//! returned, or into the channel given to [`DiskFiles::start_on`]; when the receiver is gone the
//! event is dropped. A request whose thread cannot be started is answered at once with
//! [`FilesError::Unavailable`] for each query.
//!
//! The port reads this computer's disk: a query that names a path on another machine is
//! answered with [`FilesError::WrongMachine`] before anything is read, and the request's other
//! queries go on. Every path it answers is on this computer. The one exception is the source of
//! a [`FilesQuery::StoreImage`], which may be on any machine: it only names the picture, whose
//! content the query brings.
//!
//! A scan resolves the folder to its canonical path, checks it is a directory, and looks for
//! each of the [`SCAN_ENTRIES`] in it; a check that fails is [`FilesError::Io`]. Unless the
//! folder holds `.git`, it then lists the folder's child directories, each with the entries it
//! holds; a child that cannot be inspected is listed as holding nothing. A folders query lists the
//! folders in a folder and the links to one, as [`Subfolders::of`] says, and only looks into those
//! it lists, so that a folder with very many entries is answered soon. A settings query reads
//! the project's `settings.toml` through [`FileStore::load_settings`], which writes the
//! commented template when the file is missing. A picture is kept, or read and stored in two
//! steps, as [`keep_image`](crate::attachments) describes.

use std::io;
use std::path::Path;
use std::sync::Arc;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use partitur_core::files::SCAN_ENTRIES;
use partitur_core::{
    Files, FilesAnswer, FilesError, FilesEvent, FilesQuery, FilesRequestId, FolderListing, Machine,
    MachinePath, ProjectListing, ResolvedPath, Store as _, Subfolders, WrongMachine,
};

use crate::FileStore;
use crate::attachments::{keep_image, read_image, store_image};

/// The [`Files`] port, reading the local file system on one thread per request.
#[derive(Debug, Clone)]
pub struct DiskFiles {
    store: Arc<FileStore>,
    events: UnboundedSender<FilesEvent>,
}

impl DiskFiles {
    /// Starts the port, reading the projects' settings through `store`; every outcome arrives
    /// on the returned receiver.
    pub fn start(store: FileStore) -> (Self, UnboundedReceiver<FilesEvent>) {
        let (events, receiver) = unbounded();
        (Self::start_on(store, events), receiver)
    }

    /// Starts the port as [`start`](Self::start) does, sending every outcome to `events`, which
    /// other ports may feed too.
    #[must_use]
    pub fn start_on(store: FileStore, events: UnboundedSender<FilesEvent>) -> Self {
        Self {
            store: Arc::new(store),
            events,
        }
    }
}

impl Files for DiskFiles {
    fn query(&self, request: FilesRequestId, queries: Vec<FilesQuery>) {
        let store = Arc::clone(&self.store);
        let events = self.events.clone();
        let count = queries.len();
        let spawned = std::thread::Builder::new()
            .name(request.to_string())
            .spawn(move || {
                let answers = queries.iter().map(|query| answer(&store, query)).collect();
                // A receiver that is gone wants no more outcomes.
                let _ = events.unbounded_send(FilesEvent::Answered { request, answers });
            });
        answer_unstarted(&self.events, request, count, spawned.map(drop));
    }
}

/// Answers a request of `count` queries whose thread did not start, with
/// [`FilesError::Unavailable`] for each; a request whose thread started is left to it.
fn answer_unstarted(
    events: &UnboundedSender<FilesEvent>,
    request: FilesRequestId,
    count: usize,
    spawned: io::Result<()>,
) {
    if let Err(error) = spawned {
        let answers = (0..count)
            .map(|_| Err(FilesError::Unavailable(error.to_string())))
            .collect();
        // A receiver that is gone wants no more outcomes.
        let _ = events.unbounded_send(FilesEvent::Answered { request, answers });
    }
}

fn answer(store: &FileStore, query: &FilesQuery) -> Result<FilesAnswer, FilesError> {
    match query {
        FilesQuery::Scan(root) => scan_folder(here(root)?).map(FilesAnswer::Scanned),
        FilesQuery::Read(path) => {
            let path = here(path)?;
            match read_text(path) {
                Ok(text) => Ok(FilesAnswer::Read(Some(text))),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    Ok(FilesAnswer::Read(None))
                }
                Err(error) => Err(io_error(path, &error)),
            }
        }
        FilesQuery::Folders(folder) => subfolders(here(folder)?).map(FilesAnswer::Folders),
        FilesQuery::Resolve(paths) => {
            let paths = paths.iter().map(here).collect::<Result<Vec<_>, _>>()?;
            Ok(FilesAnswer::Resolved(
                paths.into_iter().map(resolve).collect(),
            ))
        }
        FilesQuery::Settings(project) => store
            .load_settings(project.clone())
            .map(FilesAnswer::Settings)
            .map_err(|error| FilesError::Settings(error.to_string())),
        FilesQuery::KeepImage { source, dir } => keep_image(dir, here(source)?)
            .map(FilesAnswer::ImageKept)
            .map_err(FilesError::Image),
        FilesQuery::ReadImage(source) => read_image(here(source)?)
            .map(FilesAnswer::ImageRead)
            .map_err(FilesError::Image),
        // The path is only the picture's name, on the machine it was read on.
        FilesQuery::StoreImage {
            source,
            dir,
            picture,
        } => store_image(dir, source.on(source.machine())?, picture)
            .map(FilesAnswer::ImageKept)
            .map_err(FilesError::Image),
    }
}

/// `path` on this computer, whose file system the port reads.
///
/// # Errors
///
/// Returns [`WrongMachine`] when it is on another machine.
fn here(path: &MachinePath) -> Result<&Path, WrongMachine> {
    path.on(&Machine::Local)
}

/// The text of the file at `path`; a file that is not UTF-8 fails with the conversion's own
/// message, which names the offending bytes.
fn read_text(path: &Path) -> io::Result<String> {
    String::from_utf8(std::fs::read(path)?)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// Scans the folder `given` as a [`FilesQuery::Scan`] does: resolves it to its canonical path
/// and lists the repositories and entries in it.
///
/// # Errors
///
/// [`FilesError::NotADirectory`] when `given` is not a folder, and [`FilesError::Io`] when a
/// check or the listing fails.
pub fn scan_folder(given: &Path) -> Result<ProjectListing, FilesError> {
    let root = partitur_process::canonical(given).map_err(|_| FilesError::NotADirectory {
        path: MachinePath::local(given),
    })?;
    if !root.is_dir() {
        return Err(FilesError::NotADirectory {
            path: MachinePath::local(root),
        });
    }
    let entries = entries(&root).map_err(|error| io_error(&root, &error))?;
    let children = if entries.iter().any(|entry| entry == SCAN_ENTRIES[0]) {
        Vec::new()
    } else {
        children(&root).map_err(|error| io_error(&root, &error))?
    };
    Ok(ProjectListing {
        root: MachinePath::local(root),
        entries,
        children,
    })
}

/// The folders in `folder`, as a [`FilesQuery::Folders`] lists them.
fn subfolders(folder: &Path) -> Result<Subfolders, FilesError> {
    let listed = std::fs::read_dir(folder).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => FilesError::NotADirectory {
            path: MachinePath::local(folder),
        },
        _ => io_error(folder, &error),
    })?;
    let mut found = Vec::new();
    for entry in listed {
        let entry = entry.map_err(|error| io_error(folder, &error))?;
        let path = entry.path();
        // The kind comes with the entry; only what a link leads to has to be looked at.
        if entry
            .file_type()
            .is_ok_and(|kind| kind.is_dir() || (kind.is_symlink() && path.is_dir()))
        {
            found.push(path);
        }
    }
    let found = found.into_iter().map(MachinePath::local).collect();
    Ok(Subfolders::of(MachinePath::local(folder), found, |path| {
        let git = path.join(SCAN_ENTRIES[0]);
        git.on(&Machine::Local).is_ok_and(Path::exists)
    }))
}

/// Which of the [`SCAN_ENTRIES`] `folder` holds, in that order.
fn entries(folder: &Path) -> io::Result<Vec<String>> {
    let mut found = Vec::new();
    for name in SCAN_ENTRIES {
        if folder.join(name).try_exists()? {
            found.push(name.to_owned());
        }
    }
    Ok(found)
}

/// Every child directory of `root`, with the entries it holds.
fn children(root: &Path) -> io::Result<Vec<FolderListing>> {
    let mut children = Vec::new();
    for entry in std::fs::read_dir(root)? {
        let path = entry?.path();
        if path.is_dir() {
            children.push(FolderListing {
                entries: entries(&path).unwrap_or_default(),
                path: MachinePath::local(path),
            });
        }
    }
    Ok(children)
}

fn resolve(path: &Path) -> ResolvedPath {
    let meta = path.symlink_metadata();
    ResolvedPath {
        given: MachinePath::local(path),
        canonical: partitur_process::canonical(path)
            .ok()
            .map(MachinePath::local),
        is_symlink: meta
            .as_ref()
            .is_ok_and(|meta| meta.file_type().is_symlink()),
        present: meta.is_ok(),
    }
}

fn io_error(path: &Path, error: &io::Error) -> FilesError {
    FilesError::Io {
        path: MachinePath::local(path),
        message: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use partitur_core::testing::{at, at_host};
    use std::fs;

    use futures::StreamExt;
    use futures::executor::block_on;
    use partitur_core::{PictureBytes, ProjectId};

    use super::*;
    use crate::StatePaths;

    /// The next event `events` brings, failing the test once none came for ten seconds.
    fn next_event(events: &mut UnboundedReceiver<FilesEvent>) -> FilesEvent {
        for _ in 0..1000 {
            if let Ok(event) = events.try_recv() {
                return event;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("no answer came");
    }

    fn port(data: &Path) -> (DiskFiles, UnboundedReceiver<FilesEvent>) {
        DiskFiles::start(FileStore::new(StatePaths::under(data)))
    }

    /// The answers of one request of `queries`, as the port sends them.
    fn answers(queries: Vec<FilesQuery>) -> Vec<Result<FilesAnswer, FilesError>> {
        let data = tempfile::tempdir().unwrap();
        let (files, mut events) = port(data.path());
        files.query(FilesRequestId(4), queries);
        let FilesEvent::Answered { request, answers } = next_event(&mut events);
        assert_eq!(request, FilesRequestId(4));
        answers
    }

    fn scanned(root: &Path) -> ProjectListing {
        match answers(vec![FilesQuery::Scan(at(root.to_path_buf()))]).remove(0) {
            Ok(FilesAnswer::Scanned(listing)) => listing,
            other => panic!("not a listing: {other:?}"),
        }
    }

    /// The folders the port lists in `folder`: their names, those with `.git` marked with a star,
    /// and whether there are more.
    fn listed(folder: &Path) -> (Vec<String>, bool) {
        let mut listing = None;
        let answer = answers(vec![FilesQuery::Folders(at(folder))]).remove(0);
        if let Ok(FilesAnswer::Folders(found)) = answer {
            listing = Some(found);
        }
        let listing = listing.unwrap();
        assert_eq!(listing.folder, at(folder));
        let name = |each: &partitur_core::Subfolder| {
            assert_eq!(each.path.parent(), Some(at(folder)));
            let name = each.path.file_name().unwrap().to_string_lossy();
            format!("{name}{}", if each.git { "*" } else { "" })
        };
        (listing.folders.iter().map(name).collect(), listing.more)
    }

    #[test]
    fn folders_are_listed_by_name_with_their_git_mark() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("work");
        for folder in ["b", "C/.git", "a", ".hidden", "linked"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        fs::write(root.join("linked").join(".git"), "gitdir: ../C").unwrap();
        fs::write(root.join("notes.txt"), "text").unwrap();

        let expected = ["a", "b", "C*", "linked*"].map(str::to_owned);
        assert_eq!(listed(&root), (expected.into(), false));
        assert_eq!(listed(&root.join("a")), (Vec::new(), false));
    }

    #[cfg(unix)]
    #[test]
    fn links_to_folders_are_listed() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("work");
        fs::create_dir_all(root.join("a").join(".git")).unwrap();
        fs::write(root.join("file"), "text").unwrap();
        symlink(root.join("a"), root.join("to-a")).unwrap();
        symlink(root.join("file"), root.join("to-file")).unwrap();
        symlink(root.join("gone"), root.join("to-gone")).unwrap();

        let expected = ["a*", "to-a*"].map(str::to_owned);
        assert_eq!(listed(&root), (expected.into(), false));
    }

    #[test]
    fn a_listing_has_a_limit_and_says_so() {
        let tmp = tempfile::tempdir().unwrap();
        for number in 0..=partitur_core::FOLDERS_LIMIT {
            fs::create_dir(tmp.path().join(format!("{number:04}"))).unwrap();
        }

        let (names, more) = listed(tmp.path());

        assert_eq!((names.len(), more), (1000, true));
        assert_eq!(names.last().unwrap(), "0999");
    }

    #[test]
    fn a_folder_that_is_not_there_is_not_a_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("file");
        fs::write(&file, "text").unwrap();

        for path in [tmp.path().join("gone"), file] {
            let answer = answers(vec![FilesQuery::Folders(at(&path))]).remove(0);
            assert_eq!(answer, Err(FilesError::NotADirectory { path: at(&path) }));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_without_permission_is_an_error() {
        use std::os::unix::fs::PermissionsExt as _;

        let tmp = tempfile::tempdir().unwrap();
        let closed = tmp.path().join("closed");
        fs::create_dir(&closed).unwrap();
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads it all the same.
        let root = fs::read_dir(&closed).is_ok();

        let answer = answers(vec![FilesQuery::Folders(at(&closed))]).remove(0);
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).unwrap();

        let refused = matches!(&answer, Err(FilesError::Io { path, message })
            if *path == at(&closed) && message.contains("ermission denied"));
        assert!(root || refused, "{answer:?}");
    }

    #[test]
    fn a_picture_is_kept_through_the_port() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("shot.png");
        image::RgbImage::new(4, 2).save(&source).unwrap();
        let dir = tmp.path().join("kept");
        let keep = |source: &Path| FilesQuery::KeepImage {
            source: at(source.to_path_buf()),
            dir: dir.clone(),
        };
        let gone = tmp.path().join("gone.png");

        let mut answers = answers(vec![keep(&source), keep(&gone)]);

        assert!(matches!(
            answers.pop(),
            Some(Err(FilesError::Image(refused))) if refused.contains("gone.png")
        ));
        assert_eq!(answers, [Ok(FilesAnswer::ImageKept("1-shot.png".into()))]);
        assert!(dir.join("1-shot.png").is_file());
    }

    #[test]
    fn a_picture_kept_in_two_steps_is_the_one_kept_in_one() {
        let tmp = tempfile::tempdir().unwrap();
        let picture = tmp.path().join("shot.bmp");
        image::RgbImage::new(4, 2)
            .save_with_format(&picture, image::ImageFormat::Png)
            .unwrap();
        let folder = tmp.path().join("folder.png");
        fs::create_dir(&folder).unwrap();
        let large = tmp.path().join("large.png");
        fs::File::create(&large)
            .unwrap()
            .set_len(50 * 1024 * 1024 + 1)
            .unwrap();
        let text = tmp.path().join("text.png");
        fs::write(&text, "words").unwrap();
        let (one, two) = (tmp.path().join("one"), tmp.path().join("two"));
        let in_one = |source: &Path| {
            answers(vec![FilesQuery::KeepImage {
                source: at(source),
                dir: one.clone(),
            }])
            .remove(0)
        };
        // What the first step reads is stored as a picture of another machine would be: its
        // path there only names it.
        let in_two =
            |source: &Path| match answers(vec![FilesQuery::ReadImage(at(source))]).remove(0) {
                Ok(FilesAnswer::ImageRead(bytes)) => answers(vec![FilesQuery::StoreImage {
                    source: at_host("host", source),
                    dir: two.clone(),
                    picture: bytes,
                }])
                .remove(0),
                other => other,
            };

        assert_eq!(in_two(&picture), in_one(&picture));
        assert_eq!(
            fs::read(two.join("1-shot.png")).unwrap(),
            fs::read(one.join("1-shot.png")).unwrap()
        );
        for refused in [&folder, &large, &text] {
            // On Windows the path of a picture on a host is written with other separators.
            let told = |answer| match answer {
                Err(FilesError::Image(told)) => told.replace('\\', "/"),
                other => panic!("{other:?}"),
            };
            assert_eq!(told(in_two(refused)), told(in_one(refused)));
        }
    }

    #[test]
    fn a_stored_picture_is_checked_again() {
        let tmp = tempfile::tempdir().unwrap();
        let kept = tmp.path().join("kept");
        let source = at_host("host", "/w/shot.png");
        let store = |bytes: Vec<u8>| FilesQuery::StoreImage {
            source: source.clone(),
            dir: kept.clone(),
            picture: PictureBytes::new(bytes),
        };
        let refused = |reason: &str| {
            Err(FilesError::Image(format!(
                "cannot show /w/shot.png: {reason}"
            )))
        };

        let answers = answers(vec![
            store(b"words".to_vec()),
            store(vec![0; 50 * 1024 * 1024 + 1]),
        ]);

        assert_eq!(
            answers,
            [
                refused("it is not a PNG, JPEG, GIF or WebP image"),
                refused("it is larger than 50 MB"),
            ]
        );
        assert!(!kept.exists());
    }

    #[test]
    fn another_machines_path_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("shot.png");
        image::RgbImage::new(4, 2).save(&file).unwrap();
        let kept = tmp.path().join("kept");
        let folder = at_host("host", tmp.path());
        let picture = at_host("host", &file);
        let refused = |path: &MachinePath| {
            Err(FilesError::WrongMachine(
                path.on(&Machine::Local).unwrap_err(),
            ))
        };

        let answers = answers(vec![
            FilesQuery::Scan(folder.clone()),
            FilesQuery::Read(picture.clone()),
            FilesQuery::Resolve(vec![at(&file), picture.clone()]),
            FilesQuery::KeepImage {
                source: picture.clone(),
                dir: kept.clone(),
            },
            FilesQuery::ReadImage(picture.clone()),
            FilesQuery::Read(at(tmp.path().join("AGENTS.md"))),
        ]);

        assert_eq!(
            answers,
            [
                refused(&folder),
                refused(&picture),
                refused(&picture),
                refused(&picture),
                refused(&picture),
                Ok(FilesAnswer::Read(None)),
            ]
        );
        assert!(!kept.exists());
    }

    #[test]
    fn scan_folder_lists_repositories() {
        let dir = tempfile::tempdir().unwrap();
        let root = partitur_process::canonical(dir.path()).unwrap();
        fs::create_dir_all(root.join("a/.git")).unwrap();
        fs::write(root.join("CLAUDE.md"), "rules").unwrap();

        let listing = scan_folder(&root).unwrap();

        assert_eq!(listing.root, at(&root));
        assert_eq!(listing.entries, ["CLAUDE.md"]);
        assert_eq!(listing.children.len(), 1);
        assert!(matches!(
            scan_folder(&root.join("CLAUDE.md")),
            Err(FilesError::NotADirectory { .. })
        ));
    }

    #[test]
    fn scan_lists_repositories() {
        let dir = tempfile::tempdir().unwrap();
        let root = partitur_process::canonical(dir.path()).unwrap();
        fs::create_dir_all(root.join("b/.git")).unwrap();
        fs::create_dir_all(root.join("a")).unwrap();
        fs::write(root.join("a/.git"), "gitdir: elsewhere").unwrap();
        fs::write(root.join("a/AGENTS.md"), "rules").unwrap();
        fs::write(root.join("a/CLAUDE.md"), "claude rules").unwrap();
        fs::create_dir_all(root.join("c")).unwrap();
        fs::write(root.join("CLAUDE.md"), "rules").unwrap();
        fs::write(root.join("loose-file"), "x").unwrap();

        // Through a spelling that is not canonical.
        let mut listing = scanned(&root.join("c/.."));

        listing
            .children
            .sort_by_key(|child| child.path.display().to_string());
        assert_eq!(listing.root, at(&root));
        assert_eq!(listing.entries, ["CLAUDE.md"]);
        assert_eq!(
            listing.children,
            [
                FolderListing {
                    path: at(root.join("a")),
                    entries: vec![".git".into(), "AGENTS.md".into(), "CLAUDE.md".into()],
                },
                FolderListing {
                    path: at(root.join("b")),
                    entries: vec![".git".into()],
                },
                FolderListing {
                    path: at(root.join("c")),
                    entries: vec![],
                },
            ]
        );
    }

    #[test]
    fn a_repository_root_lists_no_children() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".git")).unwrap();
        fs::create_dir_all(dir.path().join("nested/.git")).unwrap();
        fs::write(dir.path().join("AGENTS.md"), "rules").unwrap();

        let listing = scanned(dir.path());

        assert_eq!(listing.entries, [".git", "AGENTS.md"]);
        assert!(listing.children.is_empty());
    }

    #[test]
    fn a_missing_or_file_root_is_not_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        let root = partitur_process::canonical(dir.path()).unwrap();
        let (missing, file) = (root.join("missing"), root.join("file"));
        fs::write(&file, "x").unwrap();

        let answers = answers(vec![
            FilesQuery::Scan(at(missing.clone())),
            FilesQuery::Scan(at(file.clone())),
        ]);

        assert_eq!(
            answers,
            [
                Err(FilesError::NotADirectory { path: at(missing) }),
                Err(FilesError::NotADirectory { path: at(file) }),
            ]
        );
        assert!(
            answers[0]
                .as_ref()
                .unwrap_err()
                .to_string()
                .contains("not a directory")
        );
    }

    #[test]
    fn reads_a_file_and_a_missing_one() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("AGENTS.md"), "rules").unwrap();

        let answers = answers(vec![
            FilesQuery::Read(at(dir.path().join("AGENTS.md"))),
            FilesQuery::Read(at(dir.path().join("CLAUDE.md"))),
            FilesQuery::Read(at(dir.path().to_path_buf())),
        ]);

        assert_eq!(answers[0], Ok(FilesAnswer::Read(Some("rules".into()))));
        assert_eq!(answers[1], Ok(FilesAnswer::Read(None)));
        assert!(
            matches!(&answers[2], Err(FilesError::Io { path, .. }) if *path == at(dir.path())),
            "{answers:?}"
        );
    }

    #[test]
    fn a_file_that_is_not_utf8_fails_with_the_conversions_message() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("AGENTS.md");
        fs::write(&path, [0xff, 0xfe, 0xfd]).unwrap();

        let answers = answers(vec![FilesQuery::Read(at(path.clone()))]);

        let expected = String::from_utf8(vec![0xff, 0xfe, 0xfd])
            .unwrap_err()
            .to_string();
        assert_eq!(
            answers[0],
            Err(FilesError::Io {
                path: at(path),
                message: expected
            })
        );
    }

    #[test]
    fn resolves_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = partitur_process::canonical(dir.path()).unwrap();
        fs::create_dir(root.join("real")).unwrap();

        let answers = answers(vec![FilesQuery::Resolve(vec![
            at(root.join("real/../real")),
            at(root.join("missing")),
        ])]);

        assert_eq!(
            answers,
            [Ok(FilesAnswer::Resolved(vec![
                ResolvedPath {
                    given: at(root.join("real/../real")),
                    canonical: Some(at(root.join("real"))),
                    is_symlink: false,
                    present: true,
                },
                ResolvedPath {
                    given: at(root.join("missing")),
                    canonical: None,
                    is_symlink: false,
                    present: false,
                },
            ]))]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symbolic_link_is_told_apart() {
        let dir = tempfile::tempdir().unwrap();
        let root = partitur_process::canonical(dir.path()).unwrap();
        fs::create_dir(root.join("real")).unwrap();
        std::os::unix::fs::symlink(root.join("real"), root.join("link")).unwrap();
        std::os::unix::fs::symlink(root.join("gone"), root.join("dangling")).unwrap();

        let answers = answers(vec![FilesQuery::Resolve(vec![
            at(root.join("link")),
            at(root.join("dangling")),
        ])]);

        assert_eq!(
            answers,
            [Ok(FilesAnswer::Resolved(vec![
                ResolvedPath {
                    given: at(root.join("link")),
                    canonical: Some(at(root.join("real"))),
                    is_symlink: true,
                    present: true,
                },
                ResolvedPath {
                    given: at(root.join("dangling")),
                    canonical: None,
                    is_symlink: true,
                    present: true,
                },
            ]))]
        );
    }

    #[test]
    fn settings_are_read_and_a_missing_file_gets_the_template() {
        let data = tempfile::tempdir().unwrap();
        let (files, mut events) = port(data.path());
        let project = ProjectId::new();
        let path = StatePaths::under(data.path()).settings_file(&project);

        files.query(
            FilesRequestId(1),
            vec![FilesQuery::Settings(project.clone())],
        );
        let FilesEvent::Answered { answers, .. } = next_event(&mut events);
        assert_eq!(
            answers,
            [Ok(FilesAnswer::Settings(
                partitur_core::ProjectSettings::default()
            ))]
        );
        assert!(path.is_file());

        fs::write(&path, "not = [toml").unwrap();
        files.query(FilesRequestId(2), vec![FilesQuery::Settings(project)]);
        let FilesEvent::Answered { answers, .. } = next_event(&mut events);
        assert!(
            matches!(&answers[0], Err(FilesError::Settings(text)) if text.contains("settings.toml")),
            "{answers:?}"
        );
    }

    #[test]
    fn a_request_whose_thread_did_not_start_fails_each_query() {
        let (sender, mut events) = unbounded();

        answer_unstarted(&sender, FilesRequestId(3), 2, Ok(()));
        answer_unstarted(
            &sender,
            FilesRequestId(3),
            2,
            Err(io::Error::other("no threads")),
        );
        drop(sender);

        let FilesEvent::Answered { request, answers } = next_event(&mut events);
        assert!(block_on(events.next()).is_none());
        assert_eq!(request, FilesRequestId(3));
        assert_eq!(
            answers,
            [
                Err(FilesError::Unavailable("no threads".into())),
                Err(FilesError::Unavailable("no threads".into())),
            ]
        );
    }

    #[test]
    fn an_answer_nobody_waits_for_is_dropped() {
        let data = tempfile::tempdir().unwrap();
        let (files, events) = port(data.path());
        drop(events);

        files.query(
            FilesRequestId(5),
            vec![FilesQuery::Read(at(data.path().join("x")))],
        );
    }

    #[cfg(unix)]
    mod unix {
        use std::os::unix::fs::PermissionsExt;

        use super::*;

        fn set_mode(path: &Path, mode: u32) {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        }

        /// Root bypasses permission bits, which would make the tests below pass vacuously.
        fn permissions_are_enforced(dir: &Path) -> bool {
            let probe = dir.join("probe");
            fs::create_dir(&probe).unwrap();
            set_mode(&probe, 0o000);
            let enforced = fs::read_dir(&probe).is_err();
            set_mode(&probe, 0o755);
            enforced
        }

        #[test]
        fn an_unreadable_root_reports_io() {
            let dir = tempfile::tempdir().unwrap();
            let enforced = permissions_are_enforced(dir.path());
            let root = partitur_process::canonical(dir.path())
                .unwrap()
                .join("root");
            fs::create_dir(&root).unwrap();
            set_mode(&root, 0o300);

            let result = answers(vec![FilesQuery::Scan(at(root.clone()))]);
            set_mode(&root, 0o755);

            assert!(
                !enforced
                    || matches!(&result[0], Err(FilesError::Io { path, .. }) if *path == at(root)),
                "{result:?}"
            );
        }

        #[test]
        fn an_inaccessible_root_reports_io() {
            let dir = tempfile::tempdir().unwrap();
            let enforced = permissions_are_enforced(dir.path());
            let root = partitur_process::canonical(dir.path())
                .unwrap()
                .join("root");
            fs::create_dir(&root).unwrap();
            set_mode(&root, 0o000);

            let result = answers(vec![FilesQuery::Scan(at(root.clone()))]);
            set_mode(&root, 0o755);

            assert!(
                !enforced || matches!(result[0], Err(FilesError::Io { .. })),
                "{result:?}"
            );
        }

        #[test]
        fn an_inaccessible_child_holds_nothing() {
            let dir = tempfile::tempdir().unwrap();
            let enforced = permissions_are_enforced(dir.path());
            let root = partitur_process::canonical(dir.path()).unwrap();
            fs::create_dir_all(root.join("a/.git")).unwrap();
            let child = root.join("child");
            fs::create_dir_all(child.join(".git")).unwrap();
            set_mode(&child, 0o000);

            let listing = scanned(&root);
            set_mode(&child, 0o755);

            let held = listing
                .children
                .iter()
                .find(|listed| listed.path == at(&child))
                .map(|listed| listed.entries.clone());
            assert!(!enforced || held == Some(Vec::new()), "{listing:?}");
        }
    }
}
