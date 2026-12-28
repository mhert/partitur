//! The [`Store`] port on JSON and JSON-lines files.
//!
//! The data folder carries a format version, `format.json` (`{"format": 7}`), next to
//! `projects.json`. v0.4.0 reads `projects.json` as a bare JSON list, so that file keeps
//! exactly that shape and the version lives in a file of its own, which v0.4.0 never looks
//! at. A folder without `format.json` is format 1, and format 0 does not exist. Format 2 adds
//! sessions that work on existing branches and worktrees, which a format 1 Partitur cannot
//! read; format 1 data reads unchanged as format 2. Format 3 adds the review records of a session's
//! history, which a format 2 Partitur cannot read; format 2 data reads unchanged as format 3.
//! Format 4 adds the settings proposals of `configure_children` to a session's history and the
//! settings a child waits to take to its session, which a format 3 Partitur cannot read; format
//! 3 data reads unchanged as format 4. Format 5 adds the images an agent showed to a session's
//! history, which a format 4 Partitur cannot read; format 4 data reads unchanged as format 5.
//! Format 6 adds the host a project is on to the project list. A format 5 Partitur would take
//! such a project's folders for this computer's, so it must not read the folder; format 5 data
//! reads unchanged as format 6. Format 7 adds the outcomes of the checks of an
//! orchestrator's commands to a session's history, which a format 6 Partitur cannot read;
//! format 6 data reads unchanged as format 7.
//! The first write of a store, whether of the projects, the sessions or a history record,
//! writes `format.json` first whenever it is missing or older than [`FORMAT`], since data is
//! only in the current format once the file says so: a crash after it leaves older data marked
//! as the current format, which reads the same. The store then remembers that the folder is in its format
//! and does not check again. A folder whose format is newer than [`FORMAT`] is refused with
//! [`StoreError::NewerFormat`], on load and on every write, so an older Partitur never reads or
//! overwrites data it does not understand. The projects, a project's sessions and a session's
//! history each refuse to load from such a folder; a store checks the format before its first
//! load and remembers a format it can read.
//!
//! A session whose meta file is not a session, because the file was damaged, is left out of
//! its project's sessions and logged with its path; the file stays where it is, and the other
//! sessions of the project load.
//!
//! The release version whose notice the user dismissed is the small file `update.json`
//! (`{"dismissed": "0.7.0"}`), replaced atomically like the projects. A folder without it has
//! no dismissal, and one whose file is not that JSON is corrupt. It has no format of its own.
//!
//! A session's unsent prompt is the file `<session>_draft.json` in its folder, the
//! [`PromptDraft`] as JSON, there only while the draft is not empty. Older versions never look
//! at it, so it needs no format of its own. Its attachments whose files are gone are left out
//! when it is loaded.
//!
//! A session's meta file read without its history marks, as v0.4.0 writes it, gets them from
//! the session's history file when the sessions are loaded, and is written back with them at
//! once, so the history is read for them only once.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use partitur_core::{
    HistoryMarks, Project, ProjectId, ProjectSettings, PromptDraft, Session, SessionId, Store,
    StoreError, TranscriptRecord,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::paths::StatePaths;
use crate::settings_file::{SETTINGS_TEMPLATE, parse_settings};

/// The data format this version of the store reads and writes.
const FORMAT: u32 = 7;

/// The content of `format.json`.
#[derive(Serialize, Deserialize)]
struct FormatFile {
    format: u32,
}

/// The content of `update.json`.
#[derive(Serialize, Deserialize)]
struct UpdateFile {
    dismissed: String,
}

/// Brings data stored in format `found` up to [`FORMAT`]. Formats 1 to 6 are format 7 data as
/// they are, so there is nothing to do; a newer format is refused.
fn migrate(found: u32, path: &Path) -> Result<(), StoreError> {
    if found > FORMAT {
        return Err(StoreError::NewerFormat {
            path: path.to_path_buf(),
            found,
            known: FORMAT,
        });
    }
    Ok(())
}

/// A [`Store`] that keeps its data as files below one directory.
///
/// Projects are a pretty-printed JSON file that is replaced atomically. Each session has a
/// folder of its own holding its record, a pretty-printed JSON file that is replaced
/// atomically, and its updates, a JSON-lines file that only ever grows. See [`StatePaths`]
/// for the layout.
#[derive(Debug)]
pub struct FileStore {
    paths: StatePaths,
    /// The bytes last written to or read from each session's meta file, so that a save
    /// rewrites only the records that changed.
    metas: Mutex<HashMap<SessionId, Vec<u8>>>,
    /// Whether the data folder is known to be in [`FORMAT`], so writes need not check again.
    format_raised: AtomicBool,
    /// Whether the data folder is known to be in a format this store reads, so loads need not
    /// check again.
    format_read: AtomicBool,
}

impl FileStore {
    /// Creates a store on the layout of `paths`; nothing is touched until the first write.
    ///
    /// # Examples
    ///
    /// ```
    /// use partitur_core::{MachinePath, Project, ProjectId, Store};
    /// use partitur_store::{FileStore, StatePaths};
    ///
    /// let dir = tempfile::tempdir()?;
    /// let store = FileStore::new(StatePaths::under(dir.path()));
    /// let project = Project {
    ///     id: ProjectId::new(),
    ///     root: MachinePath::local("/work/shop"),
    ///     name: "shop".into(),
    ///     repositories: Vec::new(),
    ///     instruction_files: Vec::new(),
    ///     closed: false,
    ///     fold: partitur_core::Fold::Open,
    /// };
    ///
    /// store.save_projects(std::slice::from_ref(&project))?;
    ///
    /// assert_eq!(store.load_projects()?, vec![project]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn new(paths: StatePaths) -> Self {
        Self {
            paths,
            metas: Mutex::new(HashMap::new()),
            format_raised: AtomicBool::new(false),
            format_read: AtomicBool::new(false),
        }
    }

    /// Makes sure the data folder is in a format this store reads before anything is loaded
    /// from it. Once that has succeeded, or the store has written the format itself, the
    /// store remembers it and does not look again.
    fn readable(&self) -> Result<(), StoreError> {
        if self.format_read.load(Ordering::Acquire) || self.format_raised.load(Ordering::Acquire) {
            return Ok(());
        }
        self.check_format()?;
        self.format_read.store(true, Ordering::Release);
        Ok(())
    }

    /// Checks the data folder's format, which is 1 when `format.json` does not exist.
    /// Returns the format found.
    fn check_format(&self) -> Result<u32, StoreError> {
        let path = self.paths.format_file();
        match fs::read(&path) {
            Ok(bytes) => {
                let file: FormatFile = serde_json::from_slice(&bytes).map_err(corrupt(&path))?;
                if file.format == 0 {
                    return Err(StoreError::Corrupt {
                        path,
                        detail: "format 0 does not exist".into(),
                    });
                }
                migrate(file.format, &path)?;
                Ok(file.format)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(1),
            Err(error) => Err(io_error(&path)(error)),
        }
    }

    /// Makes sure the data folder is in [`FORMAT`] before anything is written to it: writes
    /// `format.json` when it is missing or older, and refuses a newer format. Once that has
    /// succeeded the store remembers it and does not look again.
    pub(crate) fn raise_format(&self) -> Result<(), StoreError> {
        if self.format_raised.load(Ordering::Acquire) {
            return Ok(());
        }
        if self.check_format()? < FORMAT {
            let path = self.paths.format_file();
            let bytes = serde_json::to_vec_pretty(&FormatFile { format: FORMAT })
                .map_err(corrupt(&path))?;
            write_bytes(&path, &bytes)?;
        }
        self.format_raised.store(true, Ordering::Release);
        Ok(())
    }

    /// Replays the history of `session`, a session of `project`, and says how many of its
    /// lines were skipped because they are not records.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] when the data folder's format is newer than this store reads,
    /// or the history cannot be read or holds no record at all.
    pub(crate) fn replay(
        &self,
        project: &ProjectId,
        session: &SessionId,
    ) -> Result<Replay, StoreError> {
        self.readable()?;
        let path = self.paths.history_file(project, session);
        let replay = read_history(&path)?;
        if replay.skipped > 0 {
            tracing::warn!(
                path = %path.display(),
                skipped = replay.skipped,
                "lines of a history that are not records were skipped"
            );
        }
        Ok(replay)
    }

    /// The layout the store keeps its data in.
    pub(crate) fn paths(&self) -> &StatePaths {
        &self.paths
    }

    fn known_metas(&self) -> MutexGuard<'_, HashMap<SessionId, Vec<u8>>> {
        self.metas.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Store for FileStore {
    fn load_projects(&self) -> Result<Vec<Project>, StoreError> {
        self.readable()?;
        read_list(&self.paths.projects_file())
    }

    fn save_projects(&self, projects: &[Project]) -> Result<(), StoreError> {
        self.raise_format()?;
        write_list(&self.paths.projects_file(), projects)
    }

    fn load_dismissed_update(&self) -> Result<Option<String>, StoreError> {
        let path = self.paths.update_file();
        match fs::read(&path) {
            Ok(bytes) => {
                let file: UpdateFile = serde_json::from_slice(&bytes).map_err(corrupt(&path))?;
                Ok(Some(file.dismissed))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(io_error(&path)(error)),
        }
    }

    fn save_dismissed_update(&self, version: &str) -> Result<(), StoreError> {
        self.raise_format()?;
        let path = self.paths.update_file();
        let file = UpdateFile {
            dismissed: version.to_owned(),
        };
        let bytes = serde_json::to_vec_pretty(&file).map_err(corrupt(&path))?;
        write_bytes(&path, &bytes)
    }

    fn load_sessions(&self, project: ProjectId) -> Result<Vec<Session>, StoreError> {
        self.readable()?;
        let dir = self.paths.project_dir(&project);
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(io_error(&dir)(error)),
        };
        let mut sessions = Vec::new();
        for entry in entries {
            let entry = entry.map_err(io_error(&dir))?;
            // A session is a folder; a plain file that happens to carry a session's name is
            // not one, and must not make the whole project unreadable.
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let Some(id) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<SessionId>().ok())
            else {
                continue;
            };
            let meta = self.paths.meta_file(&project, &id);
            let bytes = match fs::read(&meta) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(io_error(&meta)(error)),
            };
            let mut session: Session = match serde_json::from_slice(&bytes) {
                Ok(session) => session,
                Err(error) => {
                    // One damaged file must not take the project's other sessions with it. It
                    // stays on the disk, where nothing overwrites it.
                    tracing::warn!(
                        path = %meta.display(),
                        %error,
                        "a session whose meta file is not a session was left out"
                    );
                    continue;
                }
            };
            let mut known = bytes;
            if session.history.is_none() {
                session.history = history_marks(&self.paths.history_file(&project, &id));
                known = filled_meta(&meta, &session).unwrap_or(known);
            }
            self.known_metas().insert(id, known);
            sessions.push(session);
        }
        sessions.sort_by_cached_key(|session| (session.created_at, session.id.to_string()));
        Ok(sessions)
    }

    fn save_sessions(&self, project: ProjectId, sessions: &[Session]) -> Result<(), StoreError> {
        self.raise_format()?;
        for session in sessions {
            let meta = self.paths.meta_file(&project, &session.id);
            let bytes = serde_json::to_vec_pretty(session).map_err(corrupt(&meta))?;
            if self.known_metas().get(&session.id) == Some(&bytes) {
                continue;
            }
            write_bytes(&meta, &bytes)?;
            self.known_metas().insert(session.id.clone(), bytes);
        }
        Ok(())
    }

    fn append_record(
        &self,
        project: ProjectId,
        session: SessionId,
        update: &TranscriptRecord,
    ) -> Result<(), StoreError> {
        self.raise_format()?;
        let path = self.paths.history_file(&project, &session);
        let line = history_line(&path, update)?;
        open_history(&path)?
            .write_all(&line)
            .map_err(io_error(&path))
    }

    fn load_records(
        &self,
        project: ProjectId,
        session: SessionId,
    ) -> Result<Vec<TranscriptRecord>, StoreError> {
        self.replay(&project, &session).map(|replay| replay.records)
    }

    /// Removes the session's folder with its record and updates; a folder that was never
    /// written is no error.
    fn delete_records(&self, project: ProjectId, session: SessionId) -> Result<(), StoreError> {
        // The meta file goes first: a session is loaded only from its meta file, so a crash
        // or a failure while the rest of the folder is removed cannot bring it back.
        let meta = self.paths.meta_file(&project, &session);
        match fs::remove_file(&meta) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error(&meta)(error)),
        }
        let dir = self.paths.session_dir(&project, &session);
        match fs::remove_dir_all(&dir) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error(&dir)(error)),
        }
        self.known_metas().remove(&session);
        Ok(())
    }

    /// Names the session's `attachments` folder inside its own folder, without creating it.
    fn attachment_dir(
        &self,
        project: ProjectId,
        session: SessionId,
    ) -> Result<PathBuf, StoreError> {
        Ok(self
            .paths
            .session_dir(&project, &session)
            .join("attachments"))
    }

    /// Reads the session's draft file; a session without one has an empty draft.
    fn load_prompt_draft(
        &self,
        project: ProjectId,
        session: SessionId,
    ) -> Result<PromptDraft, StoreError> {
        let path = self.paths.draft_file(&project, &session);
        let mut draft: PromptDraft = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(corrupt(&path))?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(PromptDraft::default());
            }
            Err(error) => return Err(io_error(&path)(error)),
        };
        draft.attachments.retain(|attachment| attachment.exists());
        Ok(draft)
    }

    /// Replaces the session's draft file, or removes it for an empty draft; removing a file
    /// that is not there is no error.
    fn save_prompt_draft(
        &self,
        project: ProjectId,
        session: SessionId,
        draft: &PromptDraft,
    ) -> Result<(), StoreError> {
        let path = self.paths.draft_file(&project, &session);
        if draft.is_empty() {
            return match fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(io_error(&path)(error)),
            };
        }
        self.raise_format()?;
        let bytes = serde_json::to_vec_pretty(draft).map_err(corrupt(&path))?;
        write_bytes(&path, &bytes)
    }

    /// Reads the project's `settings.toml`. A project without one gets the commented template
    /// written and yields the defaults.
    fn load_settings(&self, project: ProjectId) -> Result<ProjectSettings, StoreError> {
        let path = self.paths.settings_file(&project);
        match fs::read_to_string(&path) {
            Ok(text) => parse_settings(&text).map_err(|error| StoreError::Corrupt {
                path,
                detail: error.to_string(),
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                write_bytes(&path, SETTINGS_TEMPLATE.as_bytes())?;
                Ok(ProjectSettings::default())
            }
            Err(error) => Err(io_error(&path)(error)),
        }
    }
}

/// `update` as the line the history file at `path` keeps of it, newline included.
pub(crate) fn history_line(path: &Path, update: &TranscriptRecord) -> Result<Vec<u8>, StoreError> {
    let mut line = serde_json::to_vec(update).map_err(corrupt(path))?;
    line.push(b'\n');
    Ok(line)
}

/// Opens the history file at `path` for appending, creating it and its folder when missing,
/// with a line a crash cut short dropped and the position at its end.
pub(crate) fn open_history(path: &Path) -> Result<File, StoreError> {
    Readers::Default.create_parent(path)?;
    // Opened for writing, not appending: Windows refuses to cut a file through a handle
    // that may only append, so the cut fragment would fail with "access denied".
    OpenOptions::new()
        .read(true)
        .write(true)
        .truncate(false)
        .create(true)
        .open(path)
        .and_then(|mut file| {
            drop_partial_line(&mut file)?;
            file.seek(SeekFrom::End(0))?;
            Ok(file)
        })
        .map_err(io_error(path))
}

pub(crate) fn io_error(path: &Path) -> impl FnOnce(io::Error) -> StoreError {
    move |source| StoreError::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn corrupt(path: &Path) -> impl FnOnce(serde_json::Error) -> StoreError {
    move |error| StoreError::Corrupt {
        path: path.to_path_buf(),
        detail: error.to_string(),
    }
}

/// What a history file gave when it was replayed.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Replay {
    /// The file's records in the order they were appended.
    pub records: Vec<TranscriptRecord>,
    /// How many complete lines are not records and were left out.
    pub skipped: usize,
}

/// Replays the history file at `path`: its records in order, none when it was never written.
///
/// Every append writes one record and its newline in a single call, so only a last line
/// without its newline is a write a crash cut short, and it is left out without a word. A
/// complete line that is not a record is damage: it is left out and counted in
/// [`Replay::skipped`], and the replay goes on with the line after it. A file whose lines are
/// all damaged holds no history at all and is corrupt.
pub(crate) fn read_history(path: &Path) -> Result<Replay, StoreError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(Replay {
                records: Vec::new(),
                skipped: 0,
            });
        }
        Err(error) => return Err(io_error(path)(error)),
    };
    let mut records = Vec::new();
    let mut skipped = 0_usize;
    let mut first_error = None;
    let mut lines = bytes.split(|byte| *byte == b'\n').peekable();
    while let Some(line) = lines.next() {
        if line.is_empty() {
            continue;
        }
        // The piece after the last newline is a line that never got its own.
        let torn = lines.peek().is_none();
        match serde_json::from_slice(line) {
            Ok(record) => records.push(record),
            Err(_) if torn => {}
            Err(error) => {
                skipped = skipped.saturating_add(1);
                first_error.get_or_insert(error);
            }
        }
    }
    match first_error {
        Some(error) if records.is_empty() => Err(corrupt(path)(error)),
        _ => Ok(Replay { records, skipped }),
    }
}

/// The marks of the history file at `path`, for a session stored without them: by v0.4.0, by
/// a Partitur before they were kept, or rewritten by v0.4.0, which drops them. The file is
/// replayed whole, once, since the marks are then written to the meta file. A missing file
/// holds nothing. `None` when the file cannot be read, as loading the session's transcript
/// then fails too.
fn history_marks(path: &Path) -> Option<HistoryMarks> {
    read_history(path)
        .ok()
        .map(|replay| HistoryMarks::of(&replay.records))
}

/// Writes `session`, whose history marks were just filled in, back to its meta file at
/// `path`, so the next start reads them instead of the history. Returns the bytes written,
/// `None` when the marks stay unknown or the file cannot be written; the next save of the
/// session list writes them then.
fn filled_meta(path: &Path, session: &Session) -> Option<Vec<u8>> {
    session.history.as_ref()?;
    let bytes = serde_json::to_vec_pretty(session).ok()?;
    write_bytes(path, &bytes).ok()?;
    Some(bytes)
}

/// Cuts a trailing line that lacks its newline off the file.
///
/// Every append writes one object and its newline in a single call, so a last line without a
/// newline is a write a crash or a full disk cut short. Appending after it would glue a valid
/// update onto the fragment and turn both into one damaged line.
fn drop_partial_line(file: &mut File) -> io::Result<()> {
    if file.metadata()?.len() == 0 {
        return Ok(());
    }
    let mut last = [0];
    file.seek(SeekFrom::End(-1))?;
    file.read_exact(&mut last)?;
    if last == [b'\n'] {
        return Ok(());
    }
    let mut bytes = Vec::new();
    file.rewind()?;
    file.read_to_end(&mut bytes)?;
    let complete = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |newline| newline + 1);
    file.set_len(complete as u64)
}

/// Reads a JSON list; a file that does not exist yet is an empty list.
fn read_list<T: DeserializeOwned>(path: &Path) -> Result<Vec<T>, StoreError> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(corrupt(path)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(io_error(path)(error)),
    }
}

/// Replaces `path` with the JSON list, so that a crash leaves either the old file or the new
/// one.
fn write_list<T: Serialize>(path: &Path, items: &[T]) -> Result<(), StoreError> {
    let bytes = serde_json::to_vec_pretty(items).map_err(corrupt(path))?;
    write_bytes(path, &bytes)
}

/// Replaces `path` with `bytes`, so that a crash leaves either the old file or the new one:
/// the data goes to a sibling `.tmp` file first, is flushed to disk, and is only then renamed
/// over the target. On Unix the parent folder is flushed too, so the rename itself survives a
/// power cut. Writes run one at a time, so two threads writing one file share its `.tmp` file
/// in turn: both succeed, and the later one's content stays.
pub(crate) fn write_bytes(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    replace(path, bytes, Readers::Default)
}

/// Who can read a file that [`replace`] writes, and the folders it makes for it.
enum Readers {
    /// Whom the system lets.
    Default,
    /// Whom these permissions let, which the file gets before it takes the old one's place. The
    /// folders are as for [`Default`](Self::Default).
    Of(fs::Permissions),
    /// The user alone, from the first byte on. Only Unix is told: elsewhere the user's profile
    /// folder keeps the others out.
    User,
}

impl Readers {
    /// Makes the folder of `path` and those above it that are missing. One that is there stays as
    /// it is.
    fn create_parent(&self, path: &Path) -> Result<(), StoreError> {
        // Only a root has no parent, and it is there.
        let folder = path.parent().unwrap_or(path);
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        if matches!(self, Self::User) {
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        }
        builder.create(folder).map_err(io_error(folder))
    }

    /// Opens the temporary file `tmp`, empty, in place of one that an interrupted write left.
    fn create(&self, tmp: &Path) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.write(true);
        if matches!(self, Self::User) {
            // The one that was left may be readable by others, and stays so for whoever has it
            // open. So it goes, and when it does not or another one takes its place, no file is
            // opened.
            let _ = fs::remove_file(tmp);
            options.create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        } else {
            options.create(true).truncate(true);
        }
        options.open(tmp)
    }
}

/// Replaces `path` with `bytes` as [`write_bytes`] describes, readable by `readers`.
fn replace(path: &Path, bytes: &[u8], readers: Readers) -> Result<(), StoreError> {
    static WRITING: Mutex<()> = Mutex::new(());
    let _one_at_a_time = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    let tmp = path.with_added_extension("tmp");
    readers.create_parent(path)?;
    let mut file = readers.create(&tmp).map_err(io_error(&tmp))?;
    file.write_all(bytes).map_err(io_error(&tmp))?;
    file.sync_all().map_err(io_error(&tmp))?;
    drop(file);
    if let Readers::Of(permissions) = readers {
        fs::set_permissions(&tmp, permissions).map_err(io_error(&tmp))?;
    }
    fs::rename(&tmp, path).map_err(io_error(path))?;
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        File::open(parent)
            .and_then(|folder| folder.sync_all())
            .map_err(io_error(parent))?;
    }
    Ok(())
}

/// How many symbolic links [`write_durably`] follows before it gives up, as the system does
/// for a loop.
const MAX_LINKS: usize = 40;

/// Replaces the file at `path` with `bytes` durably, creating its folder when it is missing:
/// a crash leaves either the old file or the new one, as for the store's own files.
///
/// A `path` that is a symbolic link stays one: the file it points to is replaced, even when
/// that does not exist yet. The new file keeps the permissions of the one it replaces, such
/// as a mode that keeps a secret from other users on Unix; a new file gets the default ones.
///
/// # Errors
///
/// Returns [`StoreError::Io`] when a link cannot be read, when the links form a loop, or when
/// the folder, the temporary file, its permissions or the rename fails.
pub fn write_durably(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let (target, permissions) = link_target(path)?;
    let readers = permissions.map_or(Readers::Default, Readers::Of);
    replace(&target, bytes, readers)
}

/// Replaces the file at `path` with `bytes` as [`write_durably`] does, for a secret: on Unix only
/// the user can read the file, from its first byte on and whatever the one it replaces allowed,
/// and enter the folders that are made for it. A folder that is there already stays as it is.
/// Elsewhere the user's profile folder has to keep the others out.
///
/// Two processes that write the same file at once can get in each other's way, so they have to
/// agree on turns.
///
/// ```
/// let dir = tempfile::tempdir()?;
/// let path = dir.path().join("keys").join("identity.json");
///
/// partitur_store::write_privately(&path, b"secret")?;
///
/// assert_eq!(std::fs::read(&path)?, b"secret");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// Returns [`StoreError::Io`] when a link cannot be read, when the links form a loop, or when
/// the folder, the temporary file or the rename fails.
pub fn write_privately(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let (target, _) = link_target(path)?;
    replace(&target, bytes, Readers::User)
}

/// The path the symbolic links starting at `path` lead to, `path` itself when it is no link,
/// and the permissions of the file there, `None` when there is none. A relative link is taken
/// from the folder of the link.
fn link_target(path: &Path) -> Result<(PathBuf, Option<fs::Permissions>), StoreError> {
    let mut current = path.to_path_buf();
    for _ in 0..MAX_LINKS {
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                let next = fs::read_link(&current).map_err(io_error(&current))?;
                current = current
                    .parent()
                    .map_or_else(|| next.clone(), |folder| folder.join(&next));
            }
            Ok(metadata) => return Ok((current, Some(metadata.permissions()))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((current, None)),
            Err(error) => return Err(io_error(&current)(error)),
        }
    }
    Err(io_error(path)(io::Error::other(
        "too many levels of symbolic links",
    )))
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use partitur_core::testing::at;
    use std::fs;
    use std::path::Path;

    #[test]
    fn write_durably_creates_the_folder_and_replaces_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config").join("config.toml");
        write_durably(&path, b"old").unwrap();
        write_durably(&path, b"new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert!(!path.with_added_extension("tmp").exists());
    }

    #[cfg(unix)]
    #[test]
    fn write_durably_writes_through_a_symlink_and_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("dotfiles").join("config.toml");
        fs::create_dir_all(real.parent().unwrap()).unwrap();
        fs::write(&real, b"old").unwrap();
        let link = dir.path().join("config.toml");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        write_durably(&link, b"new").unwrap();

        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_link(&link).unwrap(), real);
        assert_eq!(fs::read(&real).unwrap(), b"new");
        assert!(!link.with_added_extension("tmp").exists());
        assert!(!real.with_added_extension("tmp").exists());
    }

    #[cfg(unix)]
    #[test]
    fn write_durably_follows_a_relative_and_a_dangling_symlink() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("dotfiles")).unwrap();
        let link = dir.path().join("config.toml");
        std::os::unix::fs::symlink("dotfiles/config.toml", &link).unwrap();

        write_durably(&link, b"new").unwrap();

        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read(dir.path().join("dotfiles").join("config.toml")).unwrap(),
            b"new"
        );
    }

    #[cfg(unix)]
    #[test]
    fn write_durably_refuses_a_symlink_loop() {
        let dir = tempfile::tempdir().unwrap();
        let (one, two) = (dir.path().join("one"), dir.path().join("two"));
        std::os::unix::fs::symlink(&two, &one).unwrap();
        std::os::unix::fs::symlink(&one, &two).unwrap();

        let error = write_durably(&one, b"new").unwrap_err();

        assert!(
            error
                .to_string()
                .contains("too many levels of symbolic links"),
            "{error}"
        );
        assert!(fs::symlink_metadata(&one).unwrap().file_type().is_symlink());
    }

    #[test]
    fn write_durably_fails_below_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        fs::write(&file, b"not a folder").unwrap();

        let path = file.join("config.toml");

        let error = write_durably(&path, b"new");

        // On Unix the link lookup fails on the file itself, before any folder is made. Windows
        // finds nothing there, so making the file into the folder fails.
        let failing = if cfg!(windows) { &file } else { &path };
        assert!(
            matches!(&error, Err(StoreError::Io { path: failed, .. }) if failed == failing),
            "{error:?}"
        );
        assert_eq!(fs::read(&file).unwrap(), b"not a folder");
    }

    #[cfg(unix)]
    #[test]
    fn write_durably_keeps_the_file_mode() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, b"old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

        write_durably(&path, b"new").unwrap();

        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(fs::read(&path).unwrap(), b"new");
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;

        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    #[test]
    fn a_private_file_is_never_readable_by_others() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("serve");
        let path = folder.join("clients").join("identity.json");

        write_privately(&path, b"key").unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"key");
        assert_eq!(mode(&path), 0o600);
        // Both were made here.
        assert_eq!(mode(&folder), 0o700);
        assert_eq!(mode(path.parent().unwrap()), 0o700);

        // Neither a file that others could read nor what an interrupted write left lends its mode.
        let tmp = path.with_added_extension("tmp");
        for file in [&path, &tmp] {
            fs::write(file, b"old").unwrap();
            fs::set_permissions(file, fs::Permissions::from_mode(0o644)).unwrap();
        }
        write_privately(&path, b"new").unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(mode(&path), 0o600);
        assert!(!tmp.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_private_file_is_private_before_anything_is_written() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let tmp = dir.path().join("identity.json.tmp");
        fs::write(&tmp, b"left").unwrap();
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644)).unwrap();
        // Whoever opened the file that was left must not read what is written next.
        let mut opened_before = File::open(&tmp).unwrap();

        let mut file = Readers::User.create(&tmp).unwrap();

        assert_eq!(mode(&tmp), 0o600);
        assert_eq!(fs::read(&tmp).unwrap(), b"");
        file.write_all(b"key").unwrap();
        let mut seen = Vec::new();
        opened_before.read_to_end(&mut seen).unwrap();
        assert_eq!(seen, b"left");
    }

    #[cfg(unix)]
    #[test]
    fn a_private_file_does_not_go_where_a_link_in_its_way_points() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = dir.path().join("elsewhere");
        fs::write(&elsewhere, b"other").unwrap();
        let path = dir.path().join("identity.json");
        std::os::unix::fs::symlink(&elsewhere, path.with_added_extension("tmp")).unwrap();

        write_privately(&path, b"key").unwrap();

        assert_eq!(fs::read(&elsewhere).unwrap(), b"other");
        assert_eq!(fs::read(&path).unwrap(), b"key");
        assert!(!fs::symlink_metadata(&path).unwrap().is_symlink());
    }

    #[test]
    fn a_private_file_replaces_the_one_before() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remote").join("identity.json");

        write_privately(&path, b"old").unwrap();
        write_privately(&path, b"new").unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert!(!path.with_added_extension("tmp").exists());
    }

    #[test]
    fn a_private_file_that_cannot_be_written_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("identity.json");
        let tmp = path.with_added_extension("tmp");
        fs::create_dir(&tmp).unwrap();

        let error = write_privately(&path, b"key");

        assert!(
            matches!(&error, Err(StoreError::Io { path, .. }) if *path == tmp),
            "{error:?}"
        );
        assert!(!path.exists());
    }

    use partitur_core::{BackendId, Scope, Status, Workspace, WorktreePattern};

    use super::*;

    #[test]
    fn write_bytes_leaves_no_tmp_and_complete_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("projects.json");
        write_bytes(&path, b"old").unwrap();
        write_bytes(&path, b"new content").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new content");
        assert!(!path.with_added_extension("tmp").exists());
    }

    fn store(dir: &Path) -> FileStore {
        FileStore::new(StatePaths::under(dir))
    }

    fn project(name: &str) -> Project {
        Project {
            id: ProjectId::new(),
            root: at(PathBuf::from("/work").join(name)),
            name: name.into(),
            repositories: vec![partitur_core::Repository {
                id: partitur_core::RepositoryId::try_from("api").unwrap(),
                path: at("/work/api"),
                name: "api".into(),
                instruction_files: vec!["AGENTS.md".into(), "CLAUDE.md".into()],
                is_root: false,
            }],
            instruction_files: vec!["AGENTS.md".into(), "CLAUDE.md".into()],
            closed: false,
            fold: partitur_core::Fold::Open,
        }
    }

    fn session(project: &ProjectId, title: &str) -> Session {
        Session {
            id: SessionId::new(),
            project: project.clone(),
            scope: Scope::Project,
            cwd: at("/work"),
            title: title.into(),
            backend_session: None,
            backend: BackendId::try_from("claude").unwrap(),
            model: None,
            effort: None,
            status: Status::Idle,
            role: partitur_core::Role::Plain,
            auto_allow: false,
            instructions_injected: false,
            created_at: 1,
            archived: None,
            workspace: Workspace::CheckedOut,
            child_defaults: None,
            first_prompt: String::new(),
            skill: None,
            title_source: partitur_core::TitleSource::Derived,
            last_activity: 0,
            children: partitur_core::Fold::Folded,
            workflow: None,
            question: None,
            wait_reported: None,
            seen_branch: None,
            pending_settings: None,
            review_note: false,
            unread: false,
            shown_waiting: Vec::new(),
            resolved_cwd: None,
            reported: Vec::new(),
            history: Some(partitur_core::HistoryMarks::default()),
            review: partitur_core::ReviewMode::None,
            review_state: None,
        }
    }

    fn file_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn projects_round_trip_through_json() {
        let dir = tempfile::tempdir().unwrap();
        let projects = vec![project("one"), project("two")];

        store(dir.path()).save_projects(&projects).unwrap();

        assert_eq!(store(dir.path()).load_projects().unwrap(), projects);
        let text = fs::read_to_string(dir.path().join("projects.json")).unwrap();
        assert!(text.contains("\n  "), "projects.json is pretty-printed");
    }

    #[test]
    fn sessions_round_trip_per_project() {
        let dir = tempfile::tempdir().unwrap();
        let first = ProjectId::new();
        let second = ProjectId::new();
        let mine = vec![
            session_created_at(&first, "a", 1),
            session_created_at(&first, "b", 2),
        ];
        let theirs = vec![session(&second, "c")];
        let writer = store(dir.path());

        writer.save_sessions(first.clone(), &mine).unwrap();
        writer.save_sessions(second.clone(), &theirs).unwrap();
        let reader = store(dir.path());
        assert_eq!(reader.load_sessions(first.clone()).unwrap(), mine);
        assert_eq!(reader.load_sessions(second.clone()).unwrap(), theirs);

        // A session missing from the list stays on disk: only deleting its updates removes it.
        writer.save_sessions(first.clone(), &mine[..1]).unwrap();

        let reader = store(dir.path());
        assert_eq!(reader.load_sessions(first).unwrap(), mine);
        assert_eq!(reader.load_sessions(second).unwrap(), theirs);
    }

    #[test]
    fn a_project_without_settings_gets_the_commented_template() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let project = ProjectId::new();
        let path = StatePaths::under(dir.path()).settings_file(&project);

        assert_eq!(
            store.load_settings(project.clone()).unwrap(),
            ProjectSettings::default()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), SETTINGS_TEMPLATE);

        fs::write(&path, "[project]\nworktree_path = \"/wt/{branch}\"\n").unwrap();
        let settings = store.load_settings(project).unwrap();
        assert_eq!(
            settings
                .project
                .worktree_path()
                .map(WorktreePattern::as_str),
            Some("/wt/{branch}")
        );
    }

    // The files port may ask for one project's settings on two threads at once.
    #[test]
    fn settings_asked_for_at_once_all_get_the_template() {
        let dir = tempfile::tempdir().unwrap();
        for _ in 0..20 {
            let project = ProjectId::new();
            let answers: Vec<_> = std::thread::scope(|scope| {
                let asking: Vec<_> = (0..8)
                    .map(|_| {
                        let store = store(dir.path());
                        let project = project.clone();
                        scope.spawn(move || store.load_settings(project))
                    })
                    .collect();
                asking
                    .into_iter()
                    .map(|asked| asked.join().unwrap())
                    .collect()
            });
            for answer in answers {
                assert_eq!(answer.unwrap(), ProjectSettings::default());
            }
            let path = StatePaths::under(dir.path()).settings_file(&project);
            assert_eq!(fs::read_to_string(&path).unwrap(), SETTINGS_TEMPLATE);
        }
    }

    #[test]
    fn invalid_settings_are_corrupt_and_unreadable_ones_an_io_error() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let project = ProjectId::new();
        let path = StatePaths::under(dir.path()).settings_file(&project);
        fs::create_dir_all(path.parent().unwrap()).unwrap();

        fs::write(&path, "[projekt]\n").unwrap();
        let corrupt = store.load_settings(project.clone());
        assert!(
            matches!(&corrupt, Err(StoreError::Corrupt { path: at, detail })
                if *at == path && detail == "unknown section [projekt]"),
            "{corrupt:?}"
        );

        fs::write(&path, [0xff, 0xfe]).unwrap();
        let unreadable = store.load_settings(project.clone());
        assert!(
            matches!(&unreadable, Err(StoreError::Io { path: at, .. }) if *at == path),
            "{unreadable:?}"
        );
        assert_eq!(fs::read(&path).unwrap(), [0xff, 0xfe], "left untouched");

        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        let a_folder = store.load_settings(project);
        assert!(
            matches!(&a_folder, Err(StoreError::Io { path: at, .. }) if *at == path),
            "{a_folder:?}"
        );
    }

    #[test]
    fn a_missing_file_loads_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir.path().join("never-created"));

        assert!(store.load_projects().unwrap().is_empty());
        assert!(store.load_sessions(ProjectId::new()).unwrap().is_empty());
        assert!(
            store
                .load_records(ProjectId::new(), SessionId::new())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_missing_transcript_loads_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let project = ProjectId::new();
        let session = session(&project, "a");
        store
            .save_sessions(project, std::slice::from_ref(&session))
            .unwrap();

        assert!(
            store
                .load_records(session.project.clone(), session.id)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn an_empty_transcript_loads_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let project = ProjectId::new();
        let session = session(&project, "a");
        store
            .save_sessions(project.clone(), std::slice::from_ref(&session))
            .unwrap();
        fs::write(
            StatePaths::under(dir.path()).history_file(&project, &session.id),
            "",
        )
        .unwrap();

        assert!(
            store
                .load_records(session.project.clone(), session.id)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_transcript_that_cannot_be_read_is_an_io_error_with_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let project = ProjectId::new();
        let session = session(&project, "a");
        store
            .save_sessions(project.clone(), std::slice::from_ref(&session))
            .unwrap();
        let file = StatePaths::under(dir.path()).history_file(&project, &session.id);
        fs::create_dir(&file).unwrap();

        let result = store.load_records(session.project.clone(), session.id);

        assert!(matches!(
            result,
            Err(StoreError::Io { path, .. }) if path == file
        ));
    }

    #[test]
    fn malformed_json_is_reported_as_corrupt_with_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let project = ProjectId::new();
        let paths = StatePaths::under(dir.path());
        let session = SessionId::new();
        let meta_file = paths.meta_file(&project, &session);
        fs::create_dir_all(meta_file.parent().unwrap()).unwrap();
        fs::write(&meta_file, "[{").unwrap();
        fs::write(paths.projects_file(), "not json").unwrap();
        let store = store(dir.path());

        assert!(matches!(
            store.load_projects(),
            Err(StoreError::Corrupt { path, detail })
                if path == paths.projects_file() && !detail.is_empty()
        ));
        // A damaged session is left out, not an error of its project.
        assert_eq!(store.load_sessions(project).unwrap(), Vec::new());
    }

    /// `Project` as v0.4.0 defines it (`crates/partitur-core/src/project.rs` at the tag), with
    /// the id types and `Fold` as plain strings, which is what they serialise to.
    #[derive(Debug, PartialEq, serde::Deserialize)]
    struct V040Project {
        id: String,
        root: PathBuf,
        name: String,
        repositories: Vec<V040Repository>,
        has_global_instructions: bool,
        #[serde(default)]
        has_global_claude_md: bool,
        #[serde(default)]
        closed: bool,
        #[serde(default)]
        fold: String,
    }

    /// `Repository` as v0.4.0 defines it.
    #[derive(Debug, PartialEq, serde::Deserialize)]
    struct V040Repository {
        id: String,
        path: PathBuf,
        name: String,
        has_instructions: bool,
        #[serde(default)]
        has_claude_md: bool,
        is_root: bool,
    }

    /// Reads `projects.json` the way v0.4.0 does: a bare list of its `Project`.
    fn v0_4_0_reads_projects(path: &Path) -> Vec<V040Project> {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    #[test]
    fn v0_4_0_projects_load_as_format_1() {
        let dir = tempfile::tempdir().unwrap();
        // A projects.json as v0.4.0 writes it, and no format file.
        fs::write(
            dir.path().join("projects.json"),
            r#"[
  {
    "id": "0b6f2c1e-5d7a-4f55-9c7e-2f1a3b4c5d6e",
    "root": "/work/shop",
    "name": "shop",
    "repositories": [
      {
        "id": "api",
        "path": "/work/shop/api",
        "name": "api",
        "has_instructions": true,
        "has_claude_md": false,
        "is_root": false
      }
    ],
    "has_global_instructions": true,
    "has_global_claude_md": true,
    "closed": false,
    "fold": "Open"
  }
]"#,
        )
        .unwrap();

        let projects = store(dir.path()).load_projects().unwrap();

        assert_eq!(projects.len(), 1);
        let project = projects.first().unwrap();
        assert_eq!(project.name, "shop");
        assert_eq!(project.root, at("/work/shop"));
        assert_eq!(project.repositories.len(), 1);
        assert_eq!(project.instruction_files, ["AGENTS.md", "CLAUDE.md"]);
        assert_eq!(
            project.repositories.first().unwrap().instruction_files,
            ["AGENTS.md"]
        );
        assert!(!project.closed);
        assert!(!dir.path().join("format.json").exists());
    }

    #[test]
    fn saved_projects_load_in_v0_4_0_shape() {
        let dir = tempfile::tempdir().unwrap();
        let projects = vec![project("one"), project("two")];

        store(dir.path()).save_projects(&projects).unwrap();

        let read = v0_4_0_reads_projects(&dir.path().join("projects.json"));
        assert_eq!(read.len(), 2);
        for (read, saved) in read.iter().zip(&projects) {
            assert_eq!(read.id, saved.id.to_string());
            assert_eq!(at(&read.root), saved.root);
            assert_eq!(read.name, saved.name);
            assert_eq!(read.repositories.len(), saved.repositories.len());
            assert!(read.has_global_instructions && read.has_global_claude_md);
            assert!(!read.closed);
            assert_eq!(read.fold, "Open");
            let repository = read.repositories.first().unwrap();
            assert_eq!(repository.id, "api");
            assert_eq!(repository.path, PathBuf::from("/work/api"));
            assert!(repository.has_instructions && repository.has_claude_md);
            assert!(!repository.is_root);
        }
        assert_eq!(
            fs::read_to_string(dir.path().join("format.json")).unwrap(),
            "{\n  \"format\": 7\n}"
        );
        assert_eq!(store(dir.path()).load_projects().unwrap(), projects);
    }

    #[test]
    fn newer_format_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let projects = vec![project("one")];
        store(dir.path()).save_projects(&projects).unwrap();
        let projects_json = fs::read(dir.path().join("projects.json")).unwrap();
        fs::write(dir.path().join("format.json"), "{\"format\": 8}").unwrap();
        let store = store(dir.path());

        assert!(matches!(
            store.load_projects(),
            Err(StoreError::NewerFormat { found: 8, known: 7, ref path }) if *path == dir.path().join("format.json")
        ));
        // Saving must not overwrite what a newer Partitur wrote.
        assert!(matches!(
            store.save_projects(&[]),
            Err(StoreError::NewerFormat { found: 8, known: 7, ref path }) if *path == dir.path().join("format.json")
        ));
        assert_eq!(
            fs::read(dir.path().join("projects.json")).unwrap(),
            projects_json
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("format.json")).unwrap(),
            "{\"format\": 8}"
        );
    }

    #[test]
    fn a_format_1_folder_loads_and_is_written_as_format_7() {
        let dir = tempfile::tempdir().unwrap();
        let projects = vec![project("one")];
        store(dir.path()).save_projects(&projects).unwrap();
        fs::write(dir.path().join("format.json"), "{\"format\": 1}").unwrap();
        let store = store(dir.path());

        assert_eq!(store.load_projects().unwrap(), projects);
        store.save_projects(&projects).unwrap();

        assert_eq!(
            fs::read_to_string(dir.path().join("format.json")).unwrap(),
            "{\n  \"format\": 7\n}"
        );
        assert_eq!(store.load_projects().unwrap(), projects);
    }

    #[test]
    fn format_2_data_loads() {
        let dir = tempfile::tempdir().unwrap();
        let projects = vec![project("one")];
        store(dir.path()).save_projects(&projects).unwrap();
        fs::write(dir.path().join("format.json"), "{\"format\": 2}").unwrap();

        assert_eq!(store(dir.path()).load_projects().unwrap(), projects);
    }

    #[test]
    fn format_3_data_loads() {
        let dir = tempfile::tempdir().unwrap();
        let projects = vec![project("one")];
        store(dir.path()).save_projects(&projects).unwrap();
        fs::write(dir.path().join("format.json"), "{\"format\": 3}").unwrap();

        assert_eq!(store(dir.path()).load_projects().unwrap(), projects);
    }

    #[test]
    fn format_4_data_loads() {
        let dir = tempfile::tempdir().unwrap();
        let projects = vec![project("one")];
        store(dir.path()).save_projects(&projects).unwrap();
        fs::write(dir.path().join("format.json"), "{\"format\": 4}").unwrap();

        assert_eq!(store(dir.path()).load_projects().unwrap(), projects);
    }

    #[test]
    fn format_7_is_current() {
        let dir = tempfile::tempdir().unwrap();

        store(dir.path()).save_projects(&[project("one")]).unwrap();

        assert_eq!(
            fs::read_to_string(dir.path().join("format.json")).unwrap(),
            "{\n  \"format\": 7\n}"
        );
    }

    #[test]
    fn format_6_data_loads() {
        let dir = tempfile::tempdir().unwrap();
        let projects = vec![project("one")];
        store(dir.path()).save_projects(&projects).unwrap();
        fs::write(dir.path().join("format.json"), "{\"format\": 6}").unwrap();

        assert_eq!(store(dir.path()).load_projects().unwrap(), projects);
    }

    #[test]
    fn a_data_folder_of_format_5_is_raised_to_7() {
        let dir = tempfile::tempdir().unwrap();
        let projects = vec![project("one")];
        store(dir.path()).save_projects(&projects).unwrap();
        fs::write(dir.path().join("format.json"), "{\"format\": 5}").unwrap();
        let store = store(dir.path());

        assert_eq!(store.load_projects().unwrap(), projects);
        store.save_projects(&projects).unwrap();

        assert_eq!(
            fs::read_to_string(dir.path().join("format.json")).unwrap(),
            "{\n  \"format\": 7\n}"
        );
    }

    #[test]
    fn a_data_folder_of_format_6_is_raised_to_7() {
        let dir = tempfile::tempdir().unwrap();
        let projects = vec![project("one")];
        store(dir.path()).save_projects(&projects).unwrap();
        fs::write(dir.path().join("format.json"), "{\"format\": 6}").unwrap();
        let store = store(dir.path());

        assert_eq!(store.load_projects().unwrap(), projects);
        store.save_projects(&projects).unwrap();

        assert_eq!(
            fs::read_to_string(dir.path().join("format.json")).unwrap(),
            "{\n  \"format\": 7\n}"
        );
    }

    #[test]
    fn format_8_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("format.json"), "{\"format\": 8}").unwrap();

        assert!(matches!(
            store(dir.path()).load_projects(),
            Err(StoreError::NewerFormat {
                found: 8,
                known: 7,
                ..
            })
        ));
    }

    #[test]
    fn the_format_is_raised_before_the_projects_are_written() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("format.json"), "{\"format\": 1}").unwrap();
        // A folder in the way of projects.json makes its write fail.
        fs::create_dir_all(dir.path().join("projects.json").join("in-the-way")).unwrap();

        assert!(matches!(
            store(dir.path()).save_projects(&[project("one")]),
            Err(StoreError::Io { .. })
        ));
        assert_eq!(
            fs::read_to_string(dir.path().join("format.json")).unwrap(),
            "{\n  \"format\": 7\n}"
        );
    }

    #[test]
    fn a_format_1_folder_whose_first_write_is_a_session_save_ends_at_format_7() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("format.json"), "{\"format\": 1}").unwrap();
        let project = ProjectId::new();

        store(dir.path())
            .save_sessions(project.clone(), &[session(&project, "a")])
            .unwrap();

        assert_eq!(
            fs::read_to_string(dir.path().join("format.json")).unwrap(),
            "{\n  \"format\": 7\n}"
        );
    }

    #[test]
    fn a_format_1_folder_whose_first_write_is_a_record_ends_at_format_7() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("format.json"), "{\"format\": 1}").unwrap();

        store(dir.path())
            .append_record(
                ProjectId::new(),
                SessionId::new(),
                &TranscriptRecord::Notice("x".into()),
            )
            .unwrap();

        assert_eq!(
            fs::read_to_string(dir.path().join("format.json")).unwrap(),
            "{\n  \"format\": 7\n}"
        );
    }

    #[test]
    fn sessions_and_records_are_not_written_into_a_newer_format() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("format.json"), "{\"format\": 8}").unwrap();
        let store = store(dir.path());
        let project = ProjectId::new();

        assert!(matches!(
            store.save_sessions(project.clone(), &[session(&project, "a")]),
            Err(StoreError::NewerFormat { found: 8, .. })
        ));
        assert!(matches!(
            store.append_record(
                project.clone(),
                SessionId::new(),
                &TranscriptRecord::Notice("x".into()),
            ),
            Err(StoreError::NewerFormat { found: 8, .. })
        ));
        assert_eq!(file_names(dir.path()), vec!["format.json".to_string()]);
    }

    #[test]
    fn the_format_is_checked_once_per_store() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let project = ProjectId::new();
        store.save_projects(&[]).unwrap();
        // Unreadable from now on: a store that has raised the format does not look again.
        fs::remove_file(dir.path().join("format.json")).unwrap();
        fs::create_dir(dir.path().join("format.json")).unwrap();

        store.save_projects(&[]).unwrap();
        store
            .save_sessions(project.clone(), &[session(&project, "a")])
            .unwrap();
        store
            .append_record(
                project,
                SessionId::new(),
                &TranscriptRecord::Notice("x".into()),
            )
            .unwrap();
    }

    #[test]
    fn a_current_format_file_is_left_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("format.json"), "{\"format\": 7}").unwrap();

        store(dir.path()).save_projects(&[project("one")]).unwrap();

        assert_eq!(
            fs::read_to_string(dir.path().join("format.json")).unwrap(),
            "{\"format\": 7}"
        );
    }

    #[test]
    fn the_current_format_loads_and_format_0_is_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StatePaths::under(dir.path());
        let store = store(dir.path());
        fs::write(paths.format_file(), "{\"format\": 1}").unwrap();
        assert!(store.load_projects().unwrap().is_empty());

        // A store looks once, so the next one finds the changed file.
        fs::write(paths.format_file(), "{\"format\": 0}").unwrap();
        assert!(matches!(
            FileStore::new(paths.clone()).load_projects(),
            Err(StoreError::Corrupt { path, .. }) if path == paths.format_file()
        ));
    }

    #[test]
    fn a_malformed_format_file_is_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StatePaths::under(dir.path());
        let store = store(dir.path());
        for text in ["not json", "{}", "{\"format\": \"one\"}"] {
            fs::write(paths.format_file(), text).unwrap();
            assert!(matches!(
                store.load_projects(),
                Err(StoreError::Corrupt { path, .. }) if path == paths.format_file()
            ));
        }
    }

    #[test]
    fn a_format_file_that_cannot_be_read_is_an_io_error() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StatePaths::under(dir.path());
        fs::create_dir(paths.format_file()).unwrap();

        assert!(matches!(
            store(dir.path()).load_projects(),
            Err(StoreError::Io { path, .. }) if path == paths.format_file()
        ));
    }

    #[test]
    fn migrating_the_current_format_changes_nothing() {
        let path = Path::new("format.json");
        assert!(migrate(FORMAT, path).is_ok());
        assert!(matches!(
            migrate(FORMAT + 1, path),
            Err(StoreError::NewerFormat { found, known, path: named })
                if found == FORMAT + 1 && known == FORMAT && named == path
        ));
    }

    #[test]
    fn a_file_that_cannot_be_read_is_an_io_error_with_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StatePaths::under(dir.path());
        fs::create_dir(paths.projects_file()).unwrap();

        let result = store(dir.path()).load_projects();

        assert!(matches!(
            result,
            Err(StoreError::Io { path, .. }) if path == paths.projects_file()
        ));
    }

    #[test]
    fn a_data_directory_that_cannot_be_created_is_an_io_error() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("blocker");
        fs::write(&blocker, "a file, not a folder").unwrap();
        let store = store(&blocker);
        let project = ProjectId::new();
        let session = session(&project, "a");

        let saved = store.save_projects(&[]);
        let sessions = store.save_sessions(project, std::slice::from_ref(&session));

        for result in [saved, sessions] {
            assert!(matches!(
                result,
                Err(StoreError::Io { path, .. }) if path.starts_with(&blocker)
            ));
        }
    }

    #[test]
    fn an_update_that_cannot_be_appended_is_an_io_error_with_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let project = ProjectId::new();
        let session = session(&project, "a");
        store
            .save_sessions(project.clone(), std::slice::from_ref(&session))
            .unwrap();
        let paths = StatePaths::under(dir.path());
        let project_dir = paths.project_dir(&project);
        fs::remove_dir_all(&project_dir).unwrap();
        fs::write(&project_dir, "a file, not a folder").unwrap();

        let result = store.append_record(
            session.project.clone(),
            session.id.clone(),
            &TranscriptRecord::Notice("x".into()),
        );

        assert!(matches!(
            result,
            Err(StoreError::Io { path, .. }) if path == paths.session_dir(&project, &session.id)
        ));
    }

    #[test]
    fn an_update_that_cannot_be_written_to_its_file_is_an_io_error_with_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let project = ProjectId::new();
        let session = session(&project, "a");
        store
            .save_sessions(project.clone(), std::slice::from_ref(&session))
            .unwrap();
        let file = StatePaths::under(dir.path()).history_file(&project, &session.id);
        fs::create_dir(&file).unwrap();

        let result = store.append_record(
            session.project.clone(),
            session.id,
            &TranscriptRecord::Notice("x".into()),
        );

        assert!(matches!(
            result,
            Err(StoreError::Io { path, .. }) if path == file
        ));
    }

    #[test]
    fn updates_append_as_json_lines_and_replay_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let project = ProjectId::new();
        let session = session(&project, "a");
        let updates = vec![
            TranscriptRecord::UserText("hi\nthere".into()),
            TranscriptRecord::AgentText("hello".into()),
            TranscriptRecord::Usage { used: 1, size: 2 },
        ];
        let writer = store(dir.path());
        writer
            .save_sessions(project.clone(), std::slice::from_ref(&session))
            .unwrap();

        for update in &updates {
            writer
                .append_record(session.project.clone(), session.id.clone(), update)
                .unwrap();
        }

        let file = StatePaths::under(dir.path()).history_file(&project, &session.id);
        let text = fs::read_to_string(file).unwrap();
        assert_eq!(text.lines().count(), 3);
        assert!(text.ends_with('\n'));
        let reader = store(dir.path());
        reader.load_sessions(project).unwrap();
        assert_eq!(
            reader
                .load_records(session.project.clone(), session.id)
                .unwrap(),
            updates
        );
    }

    /// A transcript with two updates, followed by `tail` as written by a crashed append.
    fn transcript_with_tail(dir: &Path, tail: &str) -> (FileStore, Session, PathBuf) {
        let project = ProjectId::new();
        let session = session(&project, "a");
        let store = store(dir);
        store
            .save_sessions(project.clone(), std::slice::from_ref(&session))
            .unwrap();
        store
            .append_record(
                session.project.clone(),
                session.id.clone(),
                &TranscriptRecord::UserText("a".into()),
            )
            .unwrap();
        store
            .append_record(
                session.project.clone(),
                session.id.clone(),
                &TranscriptRecord::AgentText("b".into()),
            )
            .unwrap();
        let file = StatePaths::under(dir).history_file(&project, &session.id);
        let mut text = fs::read_to_string(&file).unwrap();
        text.push_str(tail);
        fs::write(&file, text).unwrap();
        (store, session, file)
    }

    fn good_prefix() -> Vec<TranscriptRecord> {
        vec![
            TranscriptRecord::UserText("a".into()),
            TranscriptRecord::AgentText("b".into()),
        ]
    }

    #[test]
    fn a_malformed_tail_line_keeps_the_good_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let (store, session, _) =
            transcript_with_tail(dir.path(), "{\"AgentText\":\"cut off mid-wr");

        let updates = store.load_records(session.project, session.id).unwrap();

        assert_eq!(updates, good_prefix());
    }

    #[test]
    fn a_malformed_line_in_the_middle_is_skipped_and_the_replay_goes_on() {
        let dir = tempfile::tempdir().unwrap();
        let (store, session, _) =
            transcript_with_tail(dir.path(), "garbage\n{\"UserText\":\"after the break\"}\n");

        let replay = store.replay(&session.project, &session.id).unwrap();

        let mut expected = good_prefix();
        expected.push(TranscriptRecord::UserText("after the break".into()));
        assert_eq!(replay.records, expected);
        assert_eq!(replay.skipped, 1);
        assert_eq!(
            store.load_records(session.project, session.id).unwrap(),
            expected
        );
    }

    #[test]
    fn an_append_after_a_malformed_line_is_replayed() {
        let dir = tempfile::tempdir().unwrap();
        let (store, session, _) = transcript_with_tail(dir.path(), "garbage\n");

        store
            .append_record(
                session.project.clone(),
                session.id.clone(),
                &TranscriptRecord::Notice("later".into()),
            )
            .unwrap();

        let mut expected = good_prefix();
        expected.push(TranscriptRecord::Notice("later".into()));
        assert_eq!(
            store.load_records(session.project, session.id).unwrap(),
            expected
        );
    }

    #[test]
    fn a_malformed_first_line_is_skipped_when_records_follow() {
        let dir = tempfile::tempdir().unwrap();
        let (store, session, file) = transcript_with_tail(dir.path(), "");
        let text = fs::read_to_string(&file).unwrap();
        fs::write(&file, format!("garbage\n{text}")).unwrap();

        let replay = store.replay(&session.project, &session.id).unwrap();

        assert_eq!(replay.records, good_prefix());
        assert_eq!(replay.skipped, 1);
    }

    #[test]
    fn a_torn_final_line_is_not_counted_as_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let (store, session, _) =
            transcript_with_tail(dir.path(), "{\"AgentText\":\"cut off mid-wr");

        let replay = store.replay(&session.project, &session.id).unwrap();

        assert_eq!(replay.records, good_prefix());
        assert_eq!(replay.skipped, 0);
    }

    #[test]
    fn a_workflow_event_of_an_unknown_module_is_replayed_and_not_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let (store, session, _) = transcript_with_tail(
            dir.path(),
            "{\"Workflow\":{\"at\":6,\"event\":{\"later_v9\":{\"start\":{\"n\":1}}}}}\n{\"UserText\":\"after\"}\n",
        );

        let replay = store.replay(&session.project, &session.id).unwrap();

        assert_eq!(replay.skipped, 0);
        assert_eq!(replay.records.len(), 4);
        assert!(matches!(
            replay.records.get(2),
            Some(TranscriptRecord::Workflow {
                at: 6,
                event: partitur_core::WorkflowEvent::Unknown(_)
            })
        ));
    }

    #[test]
    fn appending_after_a_truncated_tail_line_drops_the_fragment() {
        let dir = tempfile::tempdir().unwrap();
        let (store, session, file) =
            transcript_with_tail(dir.path(), "{\"AgentText\":\"cut off mid-wr");

        store
            .append_record(
                session.project.clone(),
                session.id.clone(),
                &TranscriptRecord::Notice("later".into()),
            )
            .unwrap();

        let mut expected = good_prefix();
        expected.push(TranscriptRecord::Notice("later".into()));
        assert_eq!(
            store.load_records(session.project, session.id).unwrap(),
            expected
        );
        let text = fs::read_to_string(file).unwrap();
        assert_eq!(text.lines().count(), 3);
        assert!(text.ends_with('\n'));
        assert!(!text.contains("cut off"));
    }

    #[test]
    fn appending_after_a_transcript_that_is_only_a_fragment_starts_it_over() {
        let dir = tempfile::tempdir().unwrap();
        let project = ProjectId::new();
        let session = session(&project, "a");
        let store = store(dir.path());
        store
            .save_sessions(project.clone(), std::slice::from_ref(&session))
            .unwrap();
        let file = StatePaths::under(dir.path()).history_file(&project, &session.id);
        fs::write(&file, "{\"UserText\":\"never fini").unwrap();

        store
            .append_record(
                session.project.clone(),
                session.id.clone(),
                &TranscriptRecord::Notice("x".into()),
            )
            .unwrap();

        assert_eq!(
            store
                .load_records(session.project.clone(), session.id)
                .unwrap(),
            vec![TranscriptRecord::Notice("x".into())]
        );
        assert_eq!(fs::read_to_string(file).unwrap().lines().count(), 1);
    }

    #[test]
    fn appending_below_a_blocking_file_is_an_io_error() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("blocker");
        fs::write(&blocker, "a file, not a folder").unwrap();
        let store = store(&blocker);
        let project = ProjectId::new();
        let session = session(&project, "a");

        let saved = store.save_sessions(project, std::slice::from_ref(&session));
        let appended = store.append_record(
            session.project.clone(),
            session.id,
            &TranscriptRecord::Notice("x".into()),
        );

        assert!(matches!(saved, Err(StoreError::Io { .. })));
        assert!(matches!(appended, Err(StoreError::Io { .. })));
    }

    #[test]
    fn a_history_without_a_single_record_is_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let project = ProjectId::new();
        let session = session(&project, "a");
        let store = store(dir.path());
        store
            .save_sessions(project.clone(), std::slice::from_ref(&session))
            .unwrap();
        let file = StatePaths::under(dir.path()).history_file(&project, &session.id);
        fs::write(&file, "garbage\n{\"UserText\":7}\n").unwrap();

        let result = store.load_records(session.project.clone(), session.id);

        assert!(matches!(
            result,
            Err(StoreError::Corrupt { path, .. }) if path == file
        ));
    }

    #[test]
    fn writes_are_atomic_no_tmp_file_remains() {
        let dir = tempfile::tempdir().unwrap();
        let project = project("p");
        let paths = StatePaths::under(dir.path());
        let store = store(dir.path());
        // A crash between writing the temporary file and renaming it leaves this behind.
        fs::write(dir.path().join("projects.json.tmp"), "{ half a wri").unwrap();
        store.save_projects(std::slice::from_ref(&project)).unwrap();
        let session = session(&project.id, "a");
        store
            .save_sessions(project.id.clone(), std::slice::from_ref(&session))
            .unwrap();

        assert_eq!(
            file_names(dir.path()),
            vec![
                "format.json".to_string(),
                "projects".to_string(),
                "projects.json".to_string()
            ]
        );
        let only = session.id.to_string();
        assert_eq!(
            file_names(&paths.project_dir(&project.id)),
            vec![only.clone()]
        );
        assert_eq!(
            file_names(&paths.session_dir(&project.id, &session.id)),
            vec![format!("{only}_meta.json")]
        );
        assert_eq!(store.load_projects().unwrap(), vec![project]);
    }

    #[test]
    fn history_needs_no_prior_session_load() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());
        let record = TranscriptRecord::Notice("x".into());

        store
            .append_record(project.clone(), session.clone(), &record)
            .unwrap();

        assert_eq!(
            store
                .load_records(project.clone(), session.clone())
                .unwrap(),
            vec![record.clone()]
        );
        assert!(
            StatePaths::under(dir.path())
                .history_file(&project, &session)
                .is_file()
        );
        assert!(
            store
                .load_records(ProjectId::new(), session)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_fresh_store_reads_the_history_a_former_one_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let project = ProjectId::new();
        let session = session(&project, "a");
        let record = TranscriptRecord::Notice("x".into());
        let writer = store(dir.path());
        writer
            .save_sessions(project.clone(), std::slice::from_ref(&session))
            .unwrap();
        writer
            .append_record(project.clone(), session.id.clone(), &record)
            .unwrap();

        assert_eq!(
            store(dir.path()).load_records(project, session.id).unwrap(),
            vec![record]
        );
    }

    /// A session record as it was written before workflows were modules, with a plan of one
    /// task waiting for approval.
    const LEGACY_META: &str = r#"{
  "id": "d787b8ca-2cb9-4bfd-97d5-9af78d7e065a",
  "project": "5a950bd4-f017-4e35-b330-774601e52ab7",
  "scope": "Project",
  "cwd": "/work",
  "title": "t",
  "backend_session": null,
  "backend": "claude",
  "model": null,
  "effort": null,
  "status": "Idle",
  "parent": null,
  "auto_allow": false,
  "instructions_injected": false,
  "created_at": 1,
  "orchestrator": false,
  "archived": null,
  "workspace": "CheckedOut",
  "child_defaults": null,
  "first_prompt": "",
  "skill": null,
  "title_source": "Derived",
  "last_activity": 0,
  "children": "Folded",
  "workflow": {
    "workflow": "superpowers",
    "topic": "login",
    "applied": 5,
    "updated_at": 5,
    "step": "plan",
    "brainstorm_at": null,
    "gate": {
      "kind": "plan",
      "since": 4
    },
    "design": {
      "path": "docs/design.md",
      "rev": 1,
      "at": 2,
      "approved_at": 3
    },
    "plan": {
      "path": "plans/p.md",
      "rev": 1,
      "at": 4,
      "approved_at": null
    },
    "tasks": {
      "total": 1,
      "done": [],
      "current": 1,
      "phase": null,
      "checkpoints": []
    },
    "mode": null,
    "outcome": null
  }
}"#;

    /// The history of the session of [`LEGACY_META`], as it was written then.
    const LEGACY_HISTORY: &str = concat!(
        r#"{"Workflow":{"at":1,"event":{"superpowers":{"start_session":{"topic":"login"}}}}}"#,
        "\n",
        r#"{"Workflow":{"at":2,"event":{"superpowers":{"request_design_approval":{"path":"docs/design.md"}}}}}"#,
        "\n",
        r#"{"Workflow":{"at":3,"event":{"gate_closed":{"gate":"design","by":"approve"}}}}"#,
        "\n",
        r#"{"Workflow":{"at":4,"event":{"superpowers":{"request_plan_approval":{"path":"plans/p.md","tasks":[{"n":1,"title":"Add the parser","files":["src/parse.rs"]}],"checkpoints":[]}}}}}"#,
        "\n",
        r#"{"Workflow":{"at":5,"event":{"superpowers":{"start_task":{"n":1,"note":null}}}}}"#,
        "\n",
    );

    #[test]
    fn a_pre_change_history_and_meta_file_load_as_superpowers_v7() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StatePaths::under(dir.path());
        let project: ProjectId = "5a950bd4-f017-4e35-b330-774601e52ab7".parse().unwrap();
        let id: SessionId = "d787b8ca-2cb9-4bfd-97d5-9af78d7e065a".parse().unwrap();
        fs::create_dir_all(paths.session_dir(&project, &id)).unwrap();
        fs::write(paths.meta_file(&project, &id), LEGACY_META).unwrap();
        fs::write(paths.history_file(&project, &id), LEGACY_HISTORY).unwrap();
        let store = store(dir.path());

        let sessions = store.load_sessions(project.clone()).unwrap();
        let status = sessions[0].workflow.as_ref().unwrap();
        assert_eq!(status.module(), partitur_core::ModuleId::SuperpowersV7);
        assert_eq!(
            status.gate.as_ref().map(|gate| gate.kind.as_str()),
            Some("plan")
        );

        let updates = store.load_records(project.clone(), id).unwrap();
        assert_eq!(updates.len(), 5);
        let transcript = partitur_core::Transcript::from_updates(&updates);
        let rows: Vec<_> = transcript
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                partitur_core::Entry::Workflow { row: Some(row), .. } => Some(row.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            rows,
            [partitur_core::WorkflowRow::Task {
                label: "task 1".into(),
                title: Some("Add the parser".into()),
                files: vec!["src/parse.rs".into()],
                note: None,
            }]
        );
    }

    #[test]
    fn deleting_updates_removes_the_session_folder() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let project = ProjectId::new();
        let (gone, kept) = (session(&project, "a"), session(&project, "b"));
        store
            .save_sessions(project.clone(), &[gone.clone(), kept.clone()])
            .unwrap();
        for id in [&gone.id, &kept.id] {
            store
                .append_record(
                    project.clone(),
                    id.clone(),
                    &TranscriptRecord::Notice("x".into()),
                )
                .unwrap();
        }
        let paths = StatePaths::under(dir.path());

        store
            .delete_records(project.clone(), gone.id.clone())
            .unwrap();

        assert!(!paths.session_dir(&project, &gone.id).exists());
        assert!(paths.session_dir(&project, &kept.id).exists());
        assert_eq!(store.load_sessions(project).unwrap(), vec![kept.clone()]);
        assert_eq!(
            store
                .load_records(kept.project.clone(), kept.id)
                .unwrap()
                .len(),
            1
        );
        assert!(
            store
                .load_records(gone.project.clone(), gone.id)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn deleting_a_transcript_never_written_is_no_error() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let project = ProjectId::new();
        let session = session(&project, "a");
        store
            .save_sessions(project, std::slice::from_ref(&session))
            .unwrap();

        store
            .delete_records(session.project.clone(), session.id.clone())
            .unwrap();

        assert!(
            store
                .load_records(session.project.clone(), session.id)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn deleting_the_records_of_a_session_nobody_saved_is_no_error() {
        let dir = tempfile::tempdir().unwrap();

        store(dir.path())
            .delete_records(ProjectId::new(), SessionId::new())
            .unwrap();
    }

    // Unix mode bits make a folder unremovable; Windows has no such permission to set.
    #[cfg(unix)]
    #[test]
    fn a_session_folder_that_cannot_be_removed_is_an_io_error_and_keeps_its_history() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let project = ProjectId::new();
        let session = session(&project, "a");
        store
            .save_sessions(project.clone(), std::slice::from_ref(&session))
            .unwrap();
        let paths = StatePaths::under(dir.path());
        let project_dir = paths.project_dir(&project);
        fs::set_permissions(&project_dir, fs::Permissions::from_mode(0o555)).unwrap();

        let result = store.delete_records(session.project.clone(), session.id.clone());

        fs::set_permissions(&project_dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(
            result,
            Err(StoreError::Io { path, .. }) if path == paths.session_dir(&project, &session.id)
        ));
        assert!(
            store
                .load_records(session.project.clone(), session.id)
                .unwrap()
                .is_empty()
        );
    }

    // Unix mode bits make a folder unremovable; Windows has no such permission to set.
    #[cfg(unix)]
    #[test]
    fn a_session_whose_folder_is_only_partly_removed_stays_deleted() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let project = ProjectId::new();
        let session = session(&project, "a");
        store
            .save_sessions(project.clone(), std::slice::from_ref(&session))
            .unwrap();
        let paths = StatePaths::under(dir.path());
        let locked = paths.session_dir(&project, &session.id).join("locked");
        fs::create_dir(&locked).unwrap();
        fs::write(locked.join("file"), "x").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();

        let result = store.delete_records(session.project.clone(), session.id.clone());

        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(result, Err(StoreError::Io { .. })));
        assert!(
            FileStore::new(StatePaths::under(dir.path()))
                .load_sessions(project)
                .unwrap()
                .is_empty()
        );
    }

    // Unix mode bits make a folder unremovable; Windows has no such permission to set.
    #[cfg(unix)]
    #[test]
    fn a_meta_file_that_cannot_be_removed_is_an_io_error_with_its_path() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let project = ProjectId::new();
        let session = session(&project, "a");
        store
            .save_sessions(project.clone(), std::slice::from_ref(&session))
            .unwrap();
        let paths = StatePaths::under(dir.path());
        let session_dir = paths.session_dir(&project, &session.id);
        fs::set_permissions(&session_dir, fs::Permissions::from_mode(0o555)).unwrap();

        let result = store.delete_records(session.project.clone(), session.id.clone());

        fs::set_permissions(&session_dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(
            result,
            Err(StoreError::Io { path, .. }) if path == paths.meta_file(&project, &session.id)
        ));
        assert_eq!(
            FileStore::new(StatePaths::under(dir.path()))
                .load_sessions(project)
                .unwrap(),
            vec![session]
        );
    }

    #[test]
    fn a_file_named_like_a_session_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let project = ProjectId::new();
        let valid = session(&project, "a");
        store(dir.path())
            .save_sessions(project.clone(), std::slice::from_ref(&valid))
            .unwrap();
        let project_dir = StatePaths::under(dir.path()).project_dir(&project);
        fs::write(project_dir.join(SessionId::new().to_string()), "x").unwrap();

        let loaded = store(dir.path()).load_sessions(project).unwrap();

        assert_eq!(loaded, vec![valid]);
    }

    fn session_created_at(project: &ProjectId, title: &str, created_at: u64) -> Session {
        Session {
            created_at,
            ..session(project, title)
        }
    }

    #[test]
    fn each_session_is_a_folder_with_its_meta_and_history() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let project = ProjectId::new();
        let (first, second) = (session(&project, "a"), session(&project, "b"));
        store
            .save_sessions(project.clone(), &[first.clone(), second.clone()])
            .unwrap();
        store
            .append_record(
                first.project.clone(),
                first.id.clone(),
                &TranscriptRecord::Notice("x".into()),
            )
            .unwrap();
        let paths = StatePaths::under(dir.path());

        let mut folders = vec![first.id.to_string(), second.id.to_string()];
        folders.sort();
        assert_eq!(file_names(&paths.project_dir(&project)), folders);
        let id = first.id.to_string();
        assert_eq!(
            file_names(&paths.session_dir(&project, &first.id)),
            vec![format!("{id}_history.jsonl"), format!("{id}_meta.json")]
        );
        let meta = fs::read(paths.meta_file(&project, &first.id)).unwrap();
        assert_eq!(serde_json::from_slice::<Session>(&meta).unwrap(), first);
    }

    #[test]
    fn sessions_load_oldest_first_by_creation_then_id() {
        let dir = tempfile::tempdir().unwrap();
        let project = ProjectId::new();
        let late = session_created_at(&project, "late", 5);
        let mut early = [
            session_created_at(&project, "x", 1),
            session_created_at(&project, "y", 1),
        ];
        early.sort_by_key(|session| session.id.to_string());
        store(dir.path())
            .save_sessions(
                project.clone(),
                &[late.clone(), early[1].clone(), early[0].clone()],
            )
            .unwrap();

        let loaded = store(dir.path()).load_sessions(project).unwrap();

        assert_eq!(loaded, vec![early[0].clone(), early[1].clone(), late]);
    }

    #[test]
    fn old_meta_without_flag_gets_it_from_history() {
        let dir = tempfile::tempdir().unwrap();
        let writer = store(dir.path());
        let paths = StatePaths::under(dir.path());
        let project = ProjectId::new();
        let mut talked = session(&project, "talked");
        talked.history = None;
        let mut quiet = session(&project, "quiet");
        quiet.history = None;
        writer
            .save_sessions(project.clone(), &[talked.clone(), quiet.clone()])
            .unwrap();
        let records = [
            TranscriptRecord::Notice("heads up".into()),
            TranscriptRecord::AgentText("hi".into()),
            serde_json::from_str(
                r#"{"PermissionRequested":{"id":2,"tool_call_id":"t","title":"","kind":"Read","options":[]}}"#,
            )
            .unwrap(),
        ];
        for record in &records {
            writer
                .append_record(project.clone(), talked.id.clone(), record)
                .unwrap();
        }

        let loaded = store(dir.path()).load_sessions(project.clone()).unwrap();

        let marks = |sessions: &[Session], id: &SessionId| {
            sessions
                .iter()
                .find(|session| &session.id == id)
                .unwrap()
                .history
                .clone()
        };
        let expected = HistoryMarks::of(&records);
        assert!(expected.has_history && expected.has_open_permission());
        assert_eq!(marks(&loaded, &talked.id), Some(expected.clone()));
        assert_eq!(marks(&loaded, &quiet.id), Some(HistoryMarks::default()));

        // The load wrote them back, so a second start reads no history, though nothing
        // saved in between: a history that no longer parses leaves them as they were.
        let meta = fs::read_to_string(paths.meta_file(&project, &talked.id)).unwrap();
        assert!(meta.contains("\"history\""), "{meta}");
        fs::write(paths.history_file(&project, &talked.id), "not json\n").unwrap();
        let reader = store(dir.path());
        let again = reader.load_sessions(project.clone()).unwrap();
        assert_eq!(marks(&again, &talked.id), Some(expected));
        // What was written is what the store remembers: saving the loaded list rewrites
        // nothing.
        fs::write(paths.meta_file(&project, &quiet.id), "{}").unwrap();
        reader.save_sessions(project.clone(), &again).unwrap();
        assert_eq!(
            fs::read_to_string(paths.meta_file(&project, &quiet.id)).unwrap(),
            "{}"
        );
    }

    #[test]
    fn a_history_that_cannot_be_read_leaves_the_marks_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let paths = StatePaths::under(dir.path());
        let project = ProjectId::new();
        let mut broken = session(&project, "broken");
        broken.history = None;
        store
            .save_sessions(project.clone(), std::slice::from_ref(&broken))
            .unwrap();
        fs::write(paths.history_file(&project, &broken.id), "not json\n").unwrap();

        let meta = fs::read(paths.meta_file(&project, &broken.id)).unwrap();

        let loaded = store.load_sessions(project.clone()).unwrap();

        assert_eq!(loaded, [broken.clone()]);
        assert_eq!(
            fs::read(paths.meta_file(&project, &broken.id)).unwrap(),
            meta
        );
    }

    #[cfg(unix)]
    #[test]
    fn filled_marks_that_cannot_be_written_back_are_saved_with_the_list() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let paths = StatePaths::under(dir.path());
        let project = ProjectId::new();
        let mut old = session(&project, "old");
        old.history = None;
        store(dir.path())
            .save_sessions(project.clone(), std::slice::from_ref(&old))
            .unwrap();
        let folder = paths.session_dir(&project, &old.id);
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
        let reader = store(dir.path());

        let loaded = reader.load_sessions(project.clone());

        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        let loaded = loaded.unwrap();
        assert_eq!(loaded[0].history, Some(HistoryMarks::default()));
        let meta = paths.meta_file(&project, &old.id);
        assert!(!fs::read_to_string(&meta).unwrap().contains("\"history\""));
        reader.save_sessions(project, &loaded).unwrap();
        assert!(fs::read_to_string(&meta).unwrap().contains("\"history\""));
    }

    #[test]
    fn only_changed_meta_files_are_rewritten() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let project = ProjectId::new();
        let (mut a, b) = (session(&project, "a"), session(&project, "b"));
        store
            .save_sessions(project.clone(), &[a.clone(), b.clone()])
            .unwrap();
        let paths = StatePaths::under(dir.path());
        fs::write(paths.meta_file(&project, &b.id), "{}").unwrap();

        store
            .save_sessions(project.clone(), &[a.clone(), b.clone()])
            .unwrap();
        assert_eq!(
            fs::read_to_string(paths.meta_file(&project, &b.id)).unwrap(),
            "{}"
        );

        a.title = "renamed".into();
        store
            .save_sessions(project.clone(), &[a.clone(), b.clone()])
            .unwrap();

        let meta = fs::read_to_string(paths.meta_file(&project, &a.id)).unwrap();
        assert!(meta.contains("renamed"));
        assert_eq!(
            fs::read_to_string(paths.meta_file(&project, &b.id)).unwrap(),
            "{}"
        );
    }

    #[test]
    fn a_loaded_meta_file_is_not_rewritten_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let project = ProjectId::new();
        let a = session(&project, "a");
        store(dir.path())
            .save_sessions(project.clone(), std::slice::from_ref(&a))
            .unwrap();
        let reader = store(dir.path());
        reader.load_sessions(project.clone()).unwrap();
        let meta = StatePaths::under(dir.path()).meta_file(&project, &a.id);
        fs::write(&meta, "{}").unwrap();

        reader
            .save_sessions(project, std::slice::from_ref(&a))
            .unwrap();

        assert_eq!(fs::read_to_string(meta).unwrap(), "{}");
    }

    #[test]
    fn folders_without_a_meta_file_or_with_another_name_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let project = ProjectId::new();
        let valid = session(&project, "a");
        store(dir.path())
            .save_sessions(project.clone(), std::slice::from_ref(&valid))
            .unwrap();
        let paths = StatePaths::under(dir.path());
        let project_dir = paths.project_dir(&project);
        let history_only = SessionId::new();
        fs::create_dir_all(paths.session_dir(&project, &history_only)).unwrap();
        fs::write(paths.history_file(&project, &history_only), "").unwrap();
        fs::create_dir(project_dir.join("notes")).unwrap();
        fs::write(project_dir.join("stray.txt"), "x").unwrap();

        let loaded = store(dir.path()).load_sessions(project).unwrap();

        assert_eq!(loaded, vec![valid]);
    }

    #[test]
    fn a_corrupt_meta_file_leaves_out_only_its_session_and_stays_on_the_disk() {
        let dir = tempfile::tempdir().unwrap();
        let project = ProjectId::new();
        let (a, b) = (session(&project, "a"), session(&project, "b"));
        let store = store(dir.path());
        store
            .save_sessions(project.clone(), &[a.clone(), b.clone()])
            .unwrap();
        let meta = StatePaths::under(dir.path()).meta_file(&project, &a.id);
        fs::write(&meta, "[{").unwrap();

        let loaded = store.load_sessions(project.clone()).unwrap();

        assert_eq!(loaded, vec![b.clone()]);
        // Saving what was loaded does not touch the damaged file.
        store.save_sessions(project, &loaded).unwrap();
        assert_eq!(fs::read_to_string(&meta).unwrap(), "[{");
    }

    #[test]
    fn sessions_and_records_are_not_loaded_from_a_newer_format() {
        let dir = tempfile::tempdir().unwrap();
        let project = ProjectId::new();
        let a = session(&project, "a");
        let writer = store(dir.path());
        writer
            .save_sessions(project.clone(), std::slice::from_ref(&a))
            .unwrap();
        writer
            .append_record(
                project.clone(),
                a.id.clone(),
                &TranscriptRecord::Notice("x".into()),
            )
            .unwrap();
        fs::write(dir.path().join("format.json"), "{\"format\": 8}").unwrap();
        let newer = |result: Result<(), StoreError>| {
            matches!(
                result,
                Err(StoreError::NewerFormat {
                    found: 8,
                    known: 7,
                    ..
                })
            )
        };

        let sessions = store(dir.path()).load_sessions(project.clone());
        assert!(newer(sessions.map(drop)));
        let records = store(dir.path()).load_records(project, a.id);
        assert!(newer(records.map(drop)));
    }

    #[test]
    fn a_store_checks_the_format_before_its_first_load_only() {
        let dir = tempfile::tempdir().unwrap();
        let project = ProjectId::new();
        let store = store(dir.path());
        assert_eq!(store.load_sessions(project.clone()).unwrap(), Vec::new());
        // Unreadable from now on: a store that has read the format does not look again.
        fs::create_dir(dir.path().join("format.json")).unwrap();

        assert_eq!(store.load_projects().unwrap(), Vec::new());
        assert_eq!(store.load_sessions(project).unwrap(), Vec::new());
    }

    #[test]
    fn a_session_list_that_cannot_be_read_is_an_io_error_with_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let project = ProjectId::new();
        let a = session(&project, "a");
        let paths = StatePaths::under(dir.path());
        let project_dir = paths.project_dir(&project);
        fs::create_dir_all(paths.session_dir(&project, &a.id)).unwrap();
        fs::create_dir(paths.meta_file(&project, &a.id)).unwrap();

        let unreadable_meta = store(dir.path()).load_sessions(project.clone());

        assert!(matches!(
            unreadable_meta,
            Err(StoreError::Io { path, .. }) if path == paths.meta_file(&project, &a.id)
        ));
        fs::remove_dir_all(&project_dir).unwrap();
        fs::write(&project_dir, "a file, not a folder").unwrap();

        let unreadable_dir = store(dir.path()).load_sessions(project);

        assert!(matches!(
            unreadable_dir,
            Err(StoreError::Io { path, .. }) if path == project_dir
        ));
    }

    #[test]
    fn deleting_a_session_whose_folder_is_already_gone_is_no_error() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let project = ProjectId::new();
        let session = session(&project, "a");
        store
            .save_sessions(project.clone(), std::slice::from_ref(&session))
            .unwrap();
        fs::remove_dir_all(StatePaths::under(dir.path()).session_dir(&project, &session.id))
            .unwrap();

        store
            .delete_records(session.project.clone(), session.id.clone())
            .unwrap();

        assert!(
            store
                .load_records(session.project.clone(), session.id)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_poisoned_lock_does_not_stop_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let project = ProjectId::new();
        let session = session(&project, "a");
        std::thread::scope(|scope| {
            let _ = scope
                .spawn(|| {
                    let _held = store.metas.lock().unwrap();
                    panic!("poison the lock");
                })
                .join();
        });
        assert!(store.metas.is_poisoned());

        store
            .save_sessions(project, std::slice::from_ref(&session))
            .unwrap();

        store
            .append_record(
                session.project.clone(),
                session.id,
                &TranscriptRecord::Notice("x".into()),
            )
            .unwrap();
    }

    #[test]
    fn a_sessions_attachments_live_in_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let paths = StatePaths::under(dir.path());
        let project = ProjectId::new();
        let session = session(&project, "a");
        store
            .save_sessions(project.clone(), std::slice::from_ref(&session))
            .unwrap();

        let attachments = store
            .attachment_dir(session.project.clone(), session.id.clone())
            .unwrap();

        assert_eq!(
            attachments,
            paths.session_dir(&project, &session.id).join("attachments")
        );
        assert!(!attachments.exists());
    }

    #[test]
    fn an_attachment_folder_is_named_without_a_saved_session() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());

        assert_eq!(
            store
                .attachment_dir(project.clone(), session.clone())
                .unwrap(),
            StatePaths::under(dir.path())
                .session_dir(&project, &session)
                .join("attachments")
        );
    }

    #[test]
    fn deleting_a_session_removes_its_attachments() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let project = ProjectId::new();
        let session = session(&project, "a");
        store
            .save_sessions(project, std::slice::from_ref(&session))
            .unwrap();
        let attachments = store
            .attachment_dir(session.project.clone(), session.id.clone())
            .unwrap();
        fs::create_dir_all(&attachments).unwrap();
        fs::write(attachments.join("a.png"), b"x").unwrap();

        store
            .delete_records(session.project.clone(), session.id)
            .unwrap();

        assert!(!attachments.join("a.png").exists());
    }

    #[test]
    fn the_dismissed_update_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());

        store.save_dismissed_update("0.7.0").unwrap();

        assert_eq!(
            store.load_dismissed_update().unwrap(),
            Some("0.7.0".to_owned())
        );
        let text = fs::read_to_string(StatePaths::under(dir.path()).update_file()).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json, serde_json::json!({"dismissed": "0.7.0"}));
    }

    #[test]
    fn a_later_dismissal_replaces_the_earlier_one() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        store.save_dismissed_update("0.7.0").unwrap();
        store.save_dismissed_update("0.8.0").unwrap();
        assert_eq!(
            store.load_dismissed_update().unwrap(),
            Some("0.8.0".to_owned())
        );
    }

    #[test]
    fn no_update_file_is_no_dismissal() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(store(dir.path()).load_dismissed_update().unwrap(), None);
    }

    #[test]
    fn a_corrupt_update_file_names_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = StatePaths::under(dir.path()).update_file();
        fs::write(&path, "{").unwrap();

        let error = store(dir.path()).load_dismissed_update().unwrap_err();

        assert!(matches!(&error, StoreError::Corrupt { path: named, .. } if *named == path));
        assert!(error.to_string().contains("update.json"), "{error}");
    }

    #[test]
    fn an_unreadable_update_file_is_an_io_error_with_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = StatePaths::under(dir.path()).update_file();
        fs::create_dir(&path).unwrap();

        let result = store(dir.path()).load_dismissed_update();

        assert!(matches!(result, Err(StoreError::Io { path: named, .. }) if named == path));
    }

    fn draft(text: &str, attachments: Vec<PathBuf>) -> PromptDraft {
        PromptDraft {
            text: text.into(),
            attachments,
        }
    }

    #[test]
    fn a_draft_round_trips_and_drops_attachments_that_are_gone() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());
        let kept = dir.path().join("a.png");
        fs::write(&kept, b"x").unwrap();
        let gone = dir.path().join("gone.txt");

        store
            .save_prompt_draft(
                project.clone(),
                session.clone(),
                &draft("hi", vec![kept.clone(), gone]),
            )
            .unwrap();

        assert_eq!(
            store.load_prompt_draft(project, session).unwrap(),
            draft("hi", vec![kept])
        );
    }

    #[test]
    fn a_session_without_a_draft_loads_an_empty_one() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            store(dir.path())
                .load_prompt_draft(ProjectId::new(), SessionId::new())
                .unwrap(),
            PromptDraft::default()
        );
    }

    #[test]
    fn an_empty_draft_removes_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());
        let file = StatePaths::under(dir.path()).draft_file(&project, &session);
        store
            .save_prompt_draft(project.clone(), session.clone(), &draft("hi", Vec::new()))
            .unwrap();
        assert!(file.exists());

        store
            .save_prompt_draft(project.clone(), session.clone(), &PromptDraft::default())
            .unwrap();
        assert!(!file.exists());
        store
            .save_prompt_draft(project, session, &PromptDraft::default())
            .unwrap();
    }

    #[test]
    fn a_corrupt_draft_is_reported_as_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let (project, session) = (ProjectId::new(), SessionId::new());
        let file = StatePaths::under(dir.path()).draft_file(&project, &session);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "{").unwrap();

        let error = store(dir.path())
            .load_prompt_draft(project, session)
            .unwrap_err();

        assert!(
            matches!(&error, StoreError::Corrupt { path, .. } if *path == file),
            "{error}"
        );
    }

    #[test]
    fn an_unreadable_draft_is_an_io_error_and_cannot_be_removed() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());
        // A folder where the file belongs, which cannot be read or removed as a file.
        let file = StatePaths::under(dir.path()).draft_file(&project, &session);
        fs::create_dir_all(file.join("x")).unwrap();

        let read = store.load_prompt_draft(project.clone(), session.clone());
        assert!(
            matches!(&read, Err(StoreError::Io { path, .. }) if *path == file),
            "{read:?}"
        );
        let removed = store.save_prompt_draft(project, session, &PromptDraft::default());
        assert!(
            matches!(&removed, Err(StoreError::Io { path, .. }) if *path == file),
            "{removed:?}"
        );
    }

    #[test]
    fn a_draft_is_not_written_into_a_newer_format() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("format.json"), "{\"format\": 8}").unwrap();
        let (project, session) = (ProjectId::new(), SessionId::new());

        let saved = store(dir.path()).save_prompt_draft(
            project.clone(),
            session.clone(),
            &draft("hi", Vec::new()),
        );

        assert!(
            matches!(saved, Err(StoreError::NewerFormat { .. })),
            "{saved:?}"
        );
        assert!(
            !StatePaths::under(dir.path())
                .draft_file(&project, &session)
                .exists()
        );
    }

    #[test]
    fn deleting_a_session_removes_its_draft() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());
        store
            .save_prompt_draft(project.clone(), session.clone(), &draft("hi", Vec::new()))
            .unwrap();

        store
            .delete_records(project.clone(), session.clone())
            .unwrap();

        assert!(
            !StatePaths::under(dir.path())
                .draft_file(&project, &session)
                .exists()
        );
    }
}
