//! Writes behind the caller: the [`StoreQueue`] over the files [`FileStore`] keeps.
//!
//! [`FileWriter`] runs one thread, `store-writer`, that carries out every queued
//! [`StoreCommand`] in the order it was sent, so a [`Load`](StoreCommand::Load) sees every
//! write queued before it. The thread keeps each session's history file open once it has
//! appended to it, up to [`OPEN_HISTORIES`] files, and closes a session's file before a
//! [`Delete`](StoreCommand::Delete) removes its folder. An append queued for a session after
//! its delete is dropped, so it cannot bring the session's folder back, and so is a
//! [`SaveDraft`](StoreCommand::SaveDraft). A failed write, and
//! every load, is reported as a [`StoreEvent`] on the receiver [`FileWriter::start`] returns.
//!
//! Beside each history the thread keeps the session's search file, in the format the
//! crate's `search_text` module writes, whose header records how many bytes of the history it
//! covers. Every append of a searched record adds the record's line to it and writes the
//! history's new length over the one in the header, in place; an append of any other record
//! leaves the file alone. The first append to a session in a run first brings its file up to
//! date with the history: a file that covers less than the history, as a crash between the two
//! appends or an older Partitur leaves it, has the records of the history's rest appended,
//! starting a new line; a file that is missing, of another format, covers more than the history
//! has or whose rest does not start at a line boundary or does not parse is rebuilt from the
//! whole history, written to a `.tmp` file and renamed over it. The history is read line by line
//! for that and only its searched records are parsed. A search file that fails a write is
//! removed and the failure logged, not reported, since the file is rebuilt from the history
//! later.
//!
//! Once told through a [`BackfillTrigger`], and only then, the thread backfills while its queue
//! is empty: the first time it is idle it lists every session folder whose search file does not
//! cover its whole history, then brings one file up to date each time the queue is empty,
//! looking at the queue again in between. A session deleted since or appended to in this run,
//! or whose history is gone, is passed over, and a history that cannot be read is logged and
//! skipped. When none is left, which on a later start is at once, it reports
//! [`StoreEvent::SearchIndexed`], once.
//!
//! [`FileWriter::store`] hands out a [`QueuedStore`], the synchronous [`Store`] over the same
//! files. Its reads and writes of projects, sessions, histories and drafts run on the writer's thread
//! too, in queue order, and the caller waits for them: a history it loads holds every record
//! queued before. Settings and attachment folders are not written by the queue, so they are
//! answered at once.
//!
//! Dropping the [`FileWriter`] carries out every command queued before and then joins the
//! thread. Should the thread panic, it reports one [`StoreEvent::Failed`] for the command
//! `writer`, since the commands still queued are lost, and stops. A command sent after that, through a [`QueuedStore`] still held, fails as
//! [`StoreError::Unavailable`].

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use partitur_core::{
    Project, ProjectId, ProjectSettings, PromptDraft, Session, SessionId, Store, StoreCommand,
    StoreError, StoreEvent, StoreQueue, TranscriptRecord,
};

use crate::file_store::{history_line, io_error, open_history};
use crate::search_text::{self, LENGTH_DIGITS, SEARCH_FORMAT};
use crate::{FileStore, StatePaths};

/// How many history files the writer keeps open at most. Opening one more closes them all
/// first; each is opened again on its next append.
pub const OPEN_HISTORIES: usize = 64;

/// What the writer's thread is asked to do.
#[expect(
    clippy::large_enum_variant,
    reason = "almost every job is an append, which a box would only make allocate again"
)]
enum Job {
    /// A queued command.
    Command(StoreCommand),
    /// A call of a [`QueuedStore`], whose caller waits for it.
    Call(Box<dyn FnOnce(&mut Writer) + Send>),
    /// The backfill may start.
    StartBackfill,
    /// The end: every job before it is done.
    Stop,
}

/// The [`StoreQueue`] that writes on a thread of its own; see the [module](self).
#[derive(Debug)]
pub struct FileWriter {
    jobs: Sender<Job>,
    events: UnboundedSender<StoreEvent>,
    store: Arc<FileStore>,
    thread: Option<JoinHandle<()>>,
}

impl FileWriter {
    /// Starts the writer's thread over `store`; every [`StoreEvent`] arrives on the returned
    /// receiver.
    ///
    /// # Errors
    ///
    /// Returns the [`io::Error`] of a thread that cannot be started.
    pub fn start(store: FileStore) -> io::Result<(Self, UnboundedReceiver<StoreEvent>)> {
        let (events, receiver) = unbounded();
        let (jobs, inbox) = mpsc::channel();
        let store = Arc::new(store);
        let mut writer = Writer {
            store: Arc::clone(&store),
            histories: HashMap::new(),
            deleted: HashSet::new(),
            open_search: HashMap::new(),
            pending: None,
            backfill: Backfill::Waiting,
            events: events.clone(),
        };
        let thread = thread::Builder::new()
            .name("store-writer".into())
            .spawn(move || {
                let ran = panic::catch_unwind(AssertUnwindSafe(|| writer.run(&inbox)));
                if ran.is_err() {
                    let _ = writer.events.unbounded_send(panicked());
                }
            })?;
        let writer = Self {
            jobs,
            events,
            store,
            thread: Some(thread),
        };
        Ok((writer, receiver))
    }

    /// The synchronous [`Store`] over the same files, whose reads and writes wait their turn
    /// in this writer's queue.
    #[must_use]
    pub fn store(&self) -> QueuedStore {
        QueuedStore {
            jobs: self.jobs.clone(),
            store: Arc::clone(&self.store),
        }
    }

    /// The handle that lets this writer start its backfill, which it does not before.
    #[must_use]
    pub fn backfill_trigger(&self) -> BackfillTrigger {
        BackfillTrigger {
            jobs: self.jobs.clone(),
        }
    }
}

/// Starts the backfill of a [`FileWriter`]; see the [module](self).
#[derive(Debug, Clone)]
pub struct BackfillTrigger {
    jobs: Sender<Job>,
}

impl BackfillTrigger {
    /// Lets the writer backfill once every job queued before is done. Starting it again, or
    /// after the writer stopped, does nothing.
    pub fn start(&self) {
        let _ = self.jobs.send(Job::StartBackfill);
    }
}

impl StoreQueue for FileWriter {
    fn send(&self, command: StoreCommand) {
        queue(&self.jobs, &self.events, command);
    }
}

impl Drop for FileWriter {
    /// Carries out every command queued so far, then joins the thread.
    fn drop(&mut self) {
        let _ = self.jobs.send(Job::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Queues `command` on `jobs`, or reports it as failed on `events` when the thread is gone.
fn queue(jobs: &Sender<Job>, events: &UnboundedSender<StoreEvent>, command: StoreCommand) {
    if let Err(mpsc::SendError(Job::Command(command))) = jobs.send(Job::Command(command)) {
        let _ = events.unbounded_send(StoreEvent::failed(&command, stopped()));
    }
}

/// The history length the header of the search file at `path` records; `None` when the file
/// is missing, cannot be read or does not start with a header line in this format. Only as
/// many bytes as that line holds are read.
fn recorded(path: &Path) -> Option<u64> {
    let line = SEARCH_FORMAT.len() + LENGTH_DIGITS;
    let mut start = Vec::with_capacity(line + 1);
    File::open(path)
        .and_then(|file| file.take(line as u64 + 1).read_to_end(&mut start))
        .ok()?;
    search_text::covered(start.strip_suffix(b"\n").unwrap_or(&start))
}

/// Whether the search file of `session` covers its whole history: its header records the
/// history's length. A missing history is not covered.
fn covered(paths: &StatePaths, project: &ProjectId, session: &SessionId) -> bool {
    let history = fs::metadata(paths.history_file(project, session));
    history
        .is_ok_and(|history| recorded(&paths.search_file(project, session)) == Some(history.len()))
}

/// The sessions under `paths` whose search file does not cover their whole history: every
/// `projects/<project-id>/<session-id>` folder, whether it holds a history or not.
fn missing(paths: &StatePaths) -> Vec<(ProjectId, SessionId)> {
    let mut missing = Vec::new();
    for project in folder_ids::<ProjectId>(&paths.projects_dir()) {
        for session in folder_ids::<SessionId>(&paths.project_dir(&project)) {
            if !covered(paths, &project, &session) {
                missing.push((project.clone(), session));
            }
        }
    }
    missing
}

/// Brings the search file of `session` up to date with its whole history: a file that covers
/// less has the records of the rest appended, any other is rebuilt. Returns the kind of the
/// line open at the end of the file.
fn sync(
    paths: &StatePaths,
    project: &ProjectId,
    session: &SessionId,
) -> Result<Option<char>, StoreError> {
    let history = paths.history_file(project, session);
    let search = paths.search_file(project, session);
    if let Some(covered) = recorded(&search)
        && let CatchUp::Done(open) = catch_up(&history, &search, covered)?
    {
        return Ok(open);
    }
    rebuild(&history, &search)
}

/// What came of catching a search file up with its history.
enum CatchUp {
    /// The file covers the whole history, and its last line is open with this kind.
    Done(Option<char>),
    /// The file must be rebuilt instead.
    Rebuild,
}

/// Appends to the search file at `search`, which covers the first `covered` bytes of the
/// history at `history`, what the rest of the history adds, starting a new line, and records
/// the length then covered. The file must be rebuilt instead when the history is shorter or its
/// rest does not start at a line boundary.
fn catch_up(history: &Path, search: &Path, covered: u64) -> Result<CatchUp, StoreError> {
    let mut file = File::open(history).map_err(io_error(history))?;
    let length = file.metadata().map_err(io_error(history))?.len();
    if covered > length {
        return Ok(CatchUp::Rebuild);
    }
    if let Some(before) = covered.checked_sub(1) {
        let mut last = [0];
        file.seek(SeekFrom::Start(before))
            .and_then(|_| file.read_exact(&mut last))
            .map_err(io_error(history))?;
        if last != [b'\n'] {
            return Ok(CatchUp::Rebuild);
        }
    }
    let scanned = search_text::scan(&mut BufReader::new(file)).map_err(io_error(history))?;
    append_search(search, &scanned.text, covered + scanned.length)?;
    Ok(CatchUp::Done(scanned.open))
}

/// Replaces the search file at `search` with one built from the whole history at `history`,
/// written to a `.tmp` file and renamed over it; returns the kind of the line open at its end.
/// The file is derived, so it is not synced to the disk.
fn rebuild(history: &Path, search: &Path) -> Result<Option<char>, StoreError> {
    let file = File::open(history).map_err(io_error(history))?;
    let scanned = search_text::scan(&mut BufReader::new(file)).map_err(io_error(history))?;
    let mut text = search_text::header(scanned.length);
    text.push_str(&scanned.text);
    let tmp = search.with_added_extension("tmp");
    fs::write(&tmp, text).map_err(io_error(&tmp))?;
    fs::rename(&tmp, search).map_err(io_error(search))?;
    Ok(scanned.open)
}

/// Appends `text` to the search file at `path`, which is in this format, and then writes
/// `covered` over the length its header records.
fn append_search(path: &Path, text: &str, covered: u64) -> Result<(), StoreError> {
    let mut file = OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(io_error(path))?;
    file.seek(SeekFrom::End(0))
        .and_then(|_| file.write_all(text.as_bytes()))
        .and_then(|()| file.seek(SeekFrom::Start(SEARCH_FORMAT.len() as u64)))
        .and_then(|_| file.write_all(search_text::digits(covered).as_bytes()))
        .map_err(io_error(path))
}

/// Adds what `record` adds to the search file at `path`, which is in this format and whose
/// last line is open with the kind `open`, and records `length` as the history's covered
/// length; a record that adds nothing leaves the file alone. Returns the kind of the line open
/// after it.
fn extend_search(
    path: &Path,
    open: Option<char>,
    record: &TranscriptRecord,
    length: u64,
) -> Result<Option<char>, StoreError> {
    let (text, after) = search_text::addition(open, record);
    if let Some(text) = text {
        append_search(path, &text, length)?;
    }
    Ok(after)
}

/// The ids the entries of the folder `dir` are named after; none when it cannot be read.
fn folder_ids<T: FromStr>(dir: &Path) -> Vec<T> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .collect()
}

/// The failure a writer that panicked reports, once: the commands still queued are lost.
fn panicked() -> StoreEvent {
    StoreEvent::Failed {
        command: "writer",
        session: None,
        error: Arc::new(StoreError::Unavailable(
            "the store's writer failed; writes still waiting were lost".into(),
        )),
    }
}

/// Why a command sent after the writer stopped fails.
fn stopped() -> StoreError {
    StoreError::Unavailable("the store's writer has stopped".into())
}

/// The synchronous [`Store`] of a [`FileWriter`]; see the [module](self).
#[derive(Debug, Clone)]
pub struct QueuedStore {
    jobs: Sender<Job>,
    store: Arc<FileStore>,
}

impl QueuedStore {
    /// Runs `work` on the writer's thread after every job queued before, and waits for it.
    fn call<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Writer) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        let (reply, answer) = mpsc::channel();
        let job = Job::Call(Box::new(move |writer| {
            let _ = reply.send(work(writer));
        }));
        let sent = self.jobs.send(job).ok();
        sent.and_then(|()| answer.recv().ok()).ok_or_else(stopped)?
    }
}

impl Store for QueuedStore {
    fn load_projects(&self) -> Result<Vec<Project>, StoreError> {
        self.call(|writer| writer.store.load_projects())
    }

    fn save_projects(&self, projects: &[Project]) -> Result<(), StoreError> {
        let projects = projects.to_vec();
        self.call(move |writer| writer.store.save_projects(&projects))
    }

    fn load_sessions(&self, project: ProjectId) -> Result<Vec<Session>, StoreError> {
        self.call(move |writer| writer.store.load_sessions(project))
    }

    fn save_sessions(&self, project: ProjectId, sessions: &[Session]) -> Result<(), StoreError> {
        let sessions = sessions.to_vec();
        self.call(move |writer| writer.store.save_sessions(project, &sessions))
    }

    fn append_record(
        &self,
        project: ProjectId,
        session: SessionId,
        record: &TranscriptRecord,
    ) -> Result<(), StoreError> {
        let record = record.clone();
        self.call(move |writer| writer.append(&project, &session, &record))
    }

    fn load_records(
        &self,
        project: ProjectId,
        session: SessionId,
    ) -> Result<Vec<TranscriptRecord>, StoreError> {
        self.call(move |writer| writer.store.load_records(project, session))
    }

    fn delete_records(&self, project: ProjectId, session: SessionId) -> Result<(), StoreError> {
        self.call(move |writer| writer.delete(project, session))
    }

    fn attachment_dir(
        &self,
        project: ProjectId,
        session: SessionId,
    ) -> Result<PathBuf, StoreError> {
        self.store.attachment_dir(project, session)
    }

    fn load_dismissed_update(&self) -> Result<Option<String>, StoreError> {
        self.call(|writer| writer.store.load_dismissed_update())
    }

    fn save_dismissed_update(&self, version: &str) -> Result<(), StoreError> {
        let version = version.to_owned();
        self.call(move |writer| writer.store.save_dismissed_update(&version))
    }

    fn load_settings(&self, project: ProjectId) -> Result<ProjectSettings, StoreError> {
        self.store.load_settings(project)
    }

    fn load_prompt_draft(
        &self,
        project: ProjectId,
        session: SessionId,
    ) -> Result<PromptDraft, StoreError> {
        self.call(move |writer| writer.store.load_prompt_draft(project, session))
    }

    fn save_prompt_draft(
        &self,
        project: ProjectId,
        session: SessionId,
        draft: &PromptDraft,
    ) -> Result<(), StoreError> {
        let draft = draft.clone();
        self.call(move |writer| writer.save_draft(project, &session, &draft))
    }
}

/// Where the writer's backfill stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backfill {
    /// It waits for [`Job::StartBackfill`].
    Waiting,
    /// It runs whenever the queue is empty.
    Running,
    /// It is done and reported.
    Done,
}

/// A history file open for appending.
struct OpenHistory {
    file: File,
    /// The file's length in bytes.
    length: u64,
}

/// The state of the writer's thread.
struct Writer {
    store: Arc<FileStore>,
    /// The history files open for appending, by session.
    histories: HashMap<SessionId, OpenHistory>,
    /// The sessions deleted, whose later appends are dropped.
    deleted: HashSet<SessionId>,
    /// The sessions whose search file this run wrote, with the kind of the line still open
    /// at its end (`None` when it is closed).
    open_search: HashMap<SessionId, Option<char>>,
    /// The sessions whose search file the backfill is still to build; `None` until the
    /// writer is first idle and looks for them.
    pending: Option<Vec<(ProjectId, SessionId)>>,
    backfill: Backfill,
    events: UnboundedSender<StoreEvent>,
}

impl Writer {
    /// Carries out the jobs from `inbox` in order until [`Job::Stop`] or until every sender
    /// is gone. While the backfill runs, an empty inbox brings one more search file up to date
    /// before the inbox is looked at again.
    fn run(&mut self, inbox: &Receiver<Job>) {
        loop {
            let job = if self.backfill == Backfill::Running {
                match inbox.try_recv() {
                    Err(TryRecvError::Empty) => {
                        self.backfill_one();
                        continue;
                    }
                    received => received.ok(),
                }
            } else {
                inbox.recv().ok()
            };
            match job {
                Some(Job::Command(command)) => self.carry_out(&command),
                Some(Job::Call(work)) => work(self),
                Some(Job::StartBackfill) => {
                    if self.backfill == Backfill::Waiting {
                        self.backfill = Backfill::Running;
                    }
                }
                Some(Job::Stop) | None => break,
            }
        }
    }

    /// Brings the search file of the next session the backfill is to look at up to date,
    /// after listing them the first time; reports [`StoreEvent::SearchIndexed`] when none is
    /// left.
    fn backfill_one(&mut self) {
        let paths = self.store.paths();
        let pending = self.pending.get_or_insert_with(|| missing(paths));
        let Some((project, session)) = pending.pop() else {
            self.backfill = Backfill::Done;
            let _ = self.events.unbounded_send(StoreEvent::SearchIndexed);
            return;
        };
        // A session deleted since, or whose folder is gone, gets no folder back; one appended
        // to in this run is up to date.
        let history = paths.history_file(&project, &session);
        if self.deleted.contains(&session)
            || self.open_search.contains_key(&session)
            || !history.exists()
        {
            return;
        }
        if let Err(error) = sync(paths, &project, &session) {
            tracing::warn!(%error, %session, "the search file was not built");
        }
    }

    /// Adds `record`, just appended to the history of `session`, which is now `length` bytes
    /// long, to its search file. The first time in this run the file is brought up to date
    /// with the whole history instead, which holds the record. A failure is only logged: the
    /// file is removed, so it is rebuilt later.
    fn index(
        &mut self,
        project: &ProjectId,
        session: &SessionId,
        record: &TranscriptRecord,
        length: u64,
    ) {
        let paths = self.store.paths();
        let path = paths.search_file(project, session);
        let done = match self.open_search.get(session) {
            Some(&open) => extend_search(&path, open, record, length),
            None => sync(paths, project, session),
        };
        match done {
            Ok(open) => {
                self.open_search.insert(session.clone(), open);
            }
            Err(error) => {
                tracing::warn!(%error, %session, "the search file was not written");
                self.open_search.remove(session);
                let _ = fs::remove_file(&path);
            }
        }
    }

    /// Carries out `command` and reports a failure or a load.
    fn carry_out(&mut self, command: &StoreCommand) {
        let done = match command {
            StoreCommand::Append {
                project,
                session,
                record,
            } => self.append(project, session, record),
            StoreCommand::SaveProjects(projects) => self.store.save_projects(projects),
            StoreCommand::SaveDismissedUpdate(version) => self.store.save_dismissed_update(version),
            StoreCommand::SaveSessions { project, sessions } => {
                self.store.save_sessions(project.clone(), sessions)
            }
            StoreCommand::Delete { project, session } => {
                self.delete(project.clone(), session.clone())
            }
            StoreCommand::SaveDraft {
                project,
                session,
                draft,
            } => self.save_draft(project.clone(), session, draft),
            StoreCommand::Load {
                request,
                project,
                session,
            } => {
                let replay = self.store.replay(project, session);
                let skipped = replay.as_ref().map_or(0, |replay| replay.skipped);
                let _ = self.events.unbounded_send(StoreEvent::Loaded {
                    request: *request,
                    session: session.clone(),
                    records: replay.map(|replay| replay.records).map_err(Arc::new),
                });
                if skipped > 0 {
                    let _ = self.events.unbounded_send(StoreEvent::HistoryDamaged {
                        session: session.clone(),
                        path: self.store.paths().history_file(project, session),
                        skipped,
                    });
                }
                return;
            }
        };
        if let Err(error) = done {
            let _ = self
                .events
                .unbounded_send(StoreEvent::failed(command, error));
        }
    }

    /// Appends `record` to the history of `session` through its open file, opening it first
    /// when it is not open. A session deleted before is left alone. A file that fails a write
    /// is closed, so the next append opens it again and drops what the failure left.
    fn append(
        &mut self,
        project: &ProjectId,
        session: &SessionId,
        record: &TranscriptRecord,
    ) -> Result<(), StoreError> {
        if self.deleted.contains(session) {
            return Ok(());
        }
        self.store.raise_format()?;
        let path = self.store.paths().history_file(project, session);
        let line = history_line(&path, record)?;
        if self.histories.len() >= OPEN_HISTORIES && !self.histories.contains_key(session) {
            self.histories.clear();
        }
        let open = match self.histories.entry(session.clone()) {
            Entry::Occupied(open) => open.into_mut(),
            Entry::Vacant(closed) => {
                let file = open_history(&path)?;
                let length = file.metadata().map_err(io_error(&path))?.len();
                closed.insert(OpenHistory { file, length })
            }
        };
        if let Err(error) = open.file.write_all(&line) {
            self.histories.remove(session);
            return Err(io_error(&path)(error));
        }
        open.length += line.len() as u64;
        let length = open.length;
        self.index(project, session, record, length);
        Ok(())
    }

    /// Saves the draft of `session`, unless the session was deleted before.
    fn save_draft(
        &self,
        project: ProjectId,
        session: &SessionId,
        draft: &PromptDraft,
    ) -> Result<(), StoreError> {
        if self.deleted.contains(session) {
            return Ok(());
        }
        self.store
            .save_prompt_draft(project, session.clone(), draft)
    }

    /// Closes the history of `session` and removes its stored data; later appends to it are
    /// dropped.
    fn delete(&mut self, project: ProjectId, session: SessionId) -> Result<(), StoreError> {
        self.histories.remove(&session);
        self.deleted.insert(session.clone());
        self.store.delete_records(project, session)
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

    use partitur_core::testing::at;
    use std::time::{Duration, Instant};

    use partitur_core::{BackendId, LoadId, Scope, Status, Workspace};

    use super::*;

    fn project(root: &Path) -> Project {
        Project {
            id: ProjectId::new(),
            name: "p".into(),
            root: at(root.to_path_buf()),
            repositories: Vec::new(),
            instruction_files: Vec::new(),
            closed: false,
            fold: partitur_core::Fold::Folded,
        }
    }

    fn session(project: &ProjectId) -> Session {
        Session {
            id: SessionId::new(),
            project: project.clone(),
            scope: Scope::Project,
            cwd: at("/work"),
            title: "t".into(),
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

    /// A writer over `dir` whose backfill is started but still to run.
    fn start_indexing(dir: &Path) -> (FileWriter, UnboundedReceiver<StoreEvent>) {
        let (writer, receiver) = FileWriter::start(FileStore::new(StatePaths::under(dir))).unwrap();
        writer.backfill_trigger().start();
        (writer, receiver)
    }

    /// A writer over `dir` whose backfill is done and reported.
    fn start(dir: &Path) -> (FileWriter, UnboundedReceiver<StoreEvent>) {
        let (writer, mut receiver) = start_indexing(dir);
        wait_indexed(&mut receiver);
        (writer, receiver)
    }

    fn append(project: &ProjectId, session: &SessionId, text: &str) -> StoreCommand {
        StoreCommand::Append {
            project: project.clone(),
            session: session.clone(),
            record: TranscriptRecord::Notice(text.into()),
        }
    }

    /// Every event reported so far; the writer's queue is empty once a call returns.
    fn events(
        writer: &FileWriter,
        receiver: &mut UnboundedReceiver<StoreEvent>,
    ) -> Vec<StoreEvent> {
        let barrier = writer
            .store()
            .load_records(ProjectId::new(), SessionId::new());
        assert_eq!(barrier.unwrap(), []);
        std::iter::from_fn(|| receiver.try_recv().ok()).collect()
    }

    #[test]
    fn load_after_queued_append_sees_it() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, mut receiver) = start(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());

        writer.send(append(&project, &session, "one"));
        writer.send(StoreCommand::Load {
            request: LoadId(3),
            project: project.clone(),
            session: session.clone(),
        });

        assert_eq!(
            events(&writer, &mut receiver),
            [StoreEvent::Loaded {
                request: LoadId(3),
                session,
                records: Ok(vec![TranscriptRecord::Notice("one".into())]),
            }]
        );
    }

    #[test]
    fn a_queued_append_raises_a_format_1_folder_to_format_4() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("format.json"), "{\"format\": 1}").unwrap();
        let (writer, mut receiver) = start(dir.path());

        writer.send(append(&ProjectId::new(), &SessionId::new(), "one"));

        assert_eq!(events(&writer, &mut receiver), []);
        assert_eq!(
            fs::read_to_string(dir.path().join("format.json")).unwrap(),
            "{\n  \"format\": 5\n}"
        );
    }

    #[test]
    fn a_queued_append_into_a_newer_format_fails() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("format.json"), "{\"format\": 6}").unwrap();
        let (writer, mut receiver) = start(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());

        writer.send(append(&project, &session, "one"));

        // The load that waits for the queue is refused like the append.
        let barrier = writer
            .store()
            .load_records(project.clone(), session.clone());
        assert!(matches!(barrier, Err(StoreError::NewerFormat { .. })));
        assert_eq!(std::iter::from_fn(|| receiver.try_recv().ok()).count(), 1);
        assert!(
            !StatePaths::under(dir.path())
                .history_file(&project, &session)
                .exists()
        );
    }

    #[test]
    fn a_load_that_fails_reports_why() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, mut receiver) = start(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());
        let history = StatePaths::under(dir.path()).history_file(&project, &session);
        fs::create_dir_all(history.parent().unwrap()).unwrap();
        fs::write(&history, "not json\n").unwrap();

        writer.send(StoreCommand::Load {
            request: LoadId(1),
            project,
            session,
        });

        let events = events(&writer, &mut receiver);
        assert!(
            matches!(
                events.as_slice(),
                [StoreEvent::Loaded { records: Err(error), .. }]
                    if matches!(**error, StoreError::Corrupt { .. })
            ),
            "{events:?}"
        );
    }

    #[test]
    fn a_load_that_skips_a_line_says_so_after_the_records() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, mut receiver) = start(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());
        let history = StatePaths::under(dir.path()).history_file(&project, &session);
        fs::create_dir_all(history.parent().unwrap()).unwrap();
        fs::write(
            &history,
            "{\"Notice\":\"one\"}\nnot json\n{\"Notice\":\"two\"}\n",
        )
        .unwrap();

        writer.send(StoreCommand::Load {
            request: LoadId(1),
            project,
            session: session.clone(),
        });

        assert_eq!(
            events(&writer, &mut receiver),
            [
                StoreEvent::Loaded {
                    request: LoadId(1),
                    session: session.clone(),
                    records: Ok(vec![
                        TranscriptRecord::Notice("one".into()),
                        TranscriptRecord::Notice("two".into()),
                    ]),
                },
                StoreEvent::HistoryDamaged {
                    session,
                    path: history,
                    skipped: 1,
                },
            ]
        );
    }

    #[test]
    fn dropping_the_store_flushes_queued_writes() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, _receiver) = start(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());

        for n in 0..1000 {
            writer.send(append(&project, &session, &n.to_string()));
        }
        drop(writer);

        let store = FileStore::new(StatePaths::under(dir.path()));
        let records = store.load_records(project, session).unwrap();
        assert_eq!(records.len(), 1000);
        assert_eq!(records[999], TranscriptRecord::Notice("999".into()));
    }

    #[test]
    fn a_failed_append_reports_failed() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, mut receiver) = start(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());
        // A file where the project's folder belongs, so the session's folder cannot be made.
        let folder = StatePaths::under(dir.path()).session_dir(&project, &session);
        fs::create_dir_all(folder.parent().unwrap().parent().unwrap()).unwrap();
        fs::write(folder.parent().unwrap(), "in the way").unwrap();

        writer.send(append(&project, &session, "lost"));

        let events = events(&writer, &mut receiver);
        assert!(
            matches!(
                events.as_slice(),
                [StoreEvent::Failed { command: "append", session: Some(failed), error }]
                    if *failed == session && matches!(**error, StoreError::Io { .. })
            ),
            "{events:?}"
        );
    }

    #[test]
    fn saves_and_deletes_are_carried_out_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, mut receiver) = start(dir.path());
        let project = project(dir.path());
        let kept = session(&project.id);
        let gone = session(&project.id);

        writer.send(StoreCommand::SaveProjects(vec![project.clone()]));
        writer.send(StoreCommand::SaveSessions {
            project: project.id.clone(),
            sessions: vec![kept.clone(), gone.clone()],
        });
        writer.send(append(&project.id, &gone.id, "before"));
        writer.send(StoreCommand::Delete {
            project: project.id.clone(),
            session: gone.id.clone(),
        });
        writer.send(StoreCommand::SaveSessions {
            project: project.id.clone(),
            sessions: vec![kept.clone()],
        });

        assert_eq!(events(&writer, &mut receiver), []);
        let store = writer.store();
        assert_eq!(
            store.load_projects().unwrap(),
            std::slice::from_ref(&project)
        );
        assert_eq!(store.load_sessions(project.id.clone()).unwrap(), [kept]);
        let folder = StatePaths::under(dir.path()).session_dir(&project.id, &gone.id);
        assert!(!folder.exists());
    }

    #[test]
    fn an_append_queued_after_a_delete_does_not_bring_the_session_back() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, mut receiver) = start(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());
        let folder = StatePaths::under(dir.path()).session_dir(&project, &session);

        writer.send(append(&project, &session, "before"));
        writer.send(StoreCommand::Delete {
            project: project.clone(),
            session: session.clone(),
        });
        writer.send(append(&project, &session, "after"));

        assert_eq!(events(&writer, &mut receiver), []);
        assert!(!folder.exists());
    }

    #[test]
    fn failed_saves_and_deletes_report_their_command() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, mut receiver) = start(dir.path());
        let project = project(dir.path());
        let session = session(&project.id);
        let paths = StatePaths::under(dir.path());
        // A folder where the project list belongs, a file where the project's folder belongs,
        // and a folder where another session's record belongs, which no system removes as a
        // file. Windows finds no record below a file, so that cannot fail a delete there.
        fs::create_dir_all(paths.projects_file().join("x")).unwrap();
        fs::create_dir_all(paths.project_dir(&project.id).parent().unwrap()).unwrap();
        fs::write(paths.project_dir(&project.id), "in the way").unwrap();
        let (other, doomed) = (ProjectId::new(), SessionId::new());
        fs::create_dir_all(paths.meta_file(&other, &doomed).join("x")).unwrap();

        writer.send(StoreCommand::SaveProjects(vec![project.clone()]));
        writer.send(StoreCommand::SaveSessions {
            project: project.id.clone(),
            sessions: vec![session.clone()],
        });
        writer.send(StoreCommand::Delete {
            project: other,
            session: doomed.clone(),
        });

        let events = events(&writer, &mut receiver);
        assert!(
            matches!(
                events.as_slice(),
                [
                    StoreEvent::Failed { command: "save projects", session: None, .. },
                    StoreEvent::Failed { command: "save sessions", session: None, .. },
                    StoreEvent::Failed { command: "delete", session: Some(deleted), .. },
                ] if *deleted == doomed
            ),
            "{events:?}"
        );
    }

    #[test]
    fn the_queued_store_reads_and_writes_in_queue_order() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, mut receiver) = start(dir.path());
        let store = writer.store();
        let project = project(dir.path());
        let session = session(&project.id);

        store.save_projects(std::slice::from_ref(&project)).unwrap();
        store
            .save_sessions(project.id.clone(), std::slice::from_ref(&session))
            .unwrap();
        store
            .append_record(
                project.id.clone(),
                session.id.clone(),
                &TranscriptRecord::Notice("sync".into()),
            )
            .unwrap();
        writer.send(append(&project.id, &session.id, "queued"));

        assert_eq!(
            store
                .load_records(project.id.clone(), session.id.clone())
                .unwrap(),
            [
                TranscriptRecord::Notice("sync".into()),
                TranscriptRecord::Notice("queued".into()),
            ]
        );
        assert_eq!(
            store.load_projects().unwrap(),
            std::slice::from_ref(&project)
        );
        assert_eq!(
            store.load_sessions(project.id.clone()).unwrap(),
            std::slice::from_ref(&session)
        );
        assert_eq!(
            store
                .attachment_dir(project.id.clone(), session.id.clone())
                .unwrap(),
            StatePaths::under(dir.path())
                .session_dir(&project.id, &session.id)
                .join("attachments")
        );
        assert_eq!(
            store.load_settings(project.id.clone()).unwrap(),
            ProjectSettings::default()
        );
        let settings = StatePaths::under(dir.path()).settings_file(&project.id);
        fs::write(&settings, "[project]\nworktree_path = \"/wt/{branch}\"\n").unwrap();
        assert_ne!(
            store.load_settings(project.id.clone()).unwrap(),
            ProjectSettings::default()
        );
        store
            .delete_records(project.id.clone(), session.id.clone())
            .unwrap();
        assert!(
            store
                .load_records(project.id, session.id)
                .unwrap()
                .is_empty()
        );
        assert_eq!(events(&writer, &mut receiver), []);
    }

    #[test]
    fn after_the_writer_is_dropped_every_command_fails_as_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, _receiver) = start(dir.path());
        let store = writer.store();
        drop(writer);

        let error = store.load_projects().unwrap_err();
        assert!(matches!(error, StoreError::Unavailable(_)), "{error}");
        assert_eq!(error.to_string(), "the store's writer has stopped");

        let (jobs, inbox) = mpsc::channel();
        drop(inbox);
        let (events, mut receiver) = unbounded();
        let (project, session) = (ProjectId::new(), SessionId::new());
        queue(&jobs, &events, append(&project, &session, "late"));
        assert_eq!(
            receiver.try_recv().ok(),
            Some(StoreEvent::failed(
                &append(&project, &session, "late"),
                stopped()
            ))
        );
    }

    fn writer(dir: &Path) -> Writer {
        let (events, _receiver) = unbounded();
        Writer {
            store: Arc::new(FileStore::new(StatePaths::under(dir))),
            histories: HashMap::new(),
            deleted: HashSet::new(),
            open_search: HashMap::new(),
            pending: None,
            backfill: Backfill::Waiting,
            events,
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_history_that_fails_a_write_is_closed() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = writer(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());
        let history = StatePaths::under(dir.path()).history_file(&project, &session);
        fs::create_dir_all(history.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink("/dev/full", &history).unwrap();

        let error = writer
            .append(&project, &session, &TranscriptRecord::Notice("n".into()))
            .unwrap_err();

        assert!(
            matches!(error, StoreError::Io { ref path, .. } if *path == history),
            "{error}"
        );
        assert!(writer.histories.is_empty());
    }

    #[test]
    fn a_writer_that_panics_reports_it_and_fails_what_follows() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, mut receiver) = start(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());

        writer
            .jobs
            .send(Job::Call(Box::new(|_| panic!("a bug in the writer"))))
            .unwrap();
        let store = writer.store();
        assert!(matches!(
            store.load_projects(),
            Err(StoreError::Unavailable(_))
        ));
        writer.send(append(&project, &session, "late"));
        writer.send(StoreCommand::Load {
            request: LoadId(9),
            project: project.clone(),
            session: session.clone(),
        });
        drop(writer);

        let events: Vec<_> = std::iter::from_fn(|| receiver.try_recv().ok()).collect();
        assert_eq!(
            events,
            [
                panicked(),
                StoreEvent::failed(&append(&project, &session, "late"), stopped()),
                // A load is answered all the same, so whoever waits for it hears.
                StoreEvent::Loaded {
                    request: LoadId(9),
                    session,
                    records: Err(Arc::new(stopped())),
                },
            ]
        );
    }

    #[test]
    fn the_writer_keeps_a_bounded_number_of_histories_open() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = writer(dir.path());
        let project = ProjectId::new();
        let record = TranscriptRecord::Notice("n".into());
        let first = SessionId::new();
        writer.append(&project, &first, &record).unwrap();
        for _ in 1..OPEN_HISTORIES {
            writer.append(&project, &SessionId::new(), &record).unwrap();
        }
        assert_eq!(writer.histories.len(), OPEN_HISTORIES);

        writer.append(&project, &first, &record).unwrap();
        assert_eq!(writer.histories.len(), OPEN_HISTORIES);
        writer.append(&project, &SessionId::new(), &record).unwrap();
        assert_eq!(writer.histories.len(), 1);

        writer.append(&project, &first, &record).unwrap();
        assert_eq!(
            writer.store.load_records(project, first).unwrap(),
            [record.clone(), record.clone(), record]
        );
    }

    #[test]
    fn the_writer_saves_the_dismissed_update() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, mut receiver) = start(dir.path());

        writer.send(StoreCommand::SaveDismissedUpdate("0.7.0".into()));

        assert_eq!(events(&writer, &mut receiver), []);
        assert_eq!(
            writer.store().load_dismissed_update().unwrap(),
            Some("0.7.0".to_owned())
        );
        drop(writer);
        let store = FileStore::new(StatePaths::under(dir.path()));
        assert_eq!(
            store.load_dismissed_update().unwrap(),
            Some("0.7.0".to_owned())
        );
    }

    fn say(project: &ProjectId, session: &SessionId, record: TranscriptRecord) -> StoreCommand {
        StoreCommand::Append {
            project: project.clone(),
            session: session.clone(),
            record,
        }
    }

    fn user(text: &str) -> TranscriptRecord {
        TranscriptRecord::UserText(text.into())
    }

    fn reply(text: &str) -> TranscriptRecord {
        TranscriptRecord::AgentText(text.into())
    }

    fn search_file(dir: &Path, project: &ProjectId, session: &SessionId) -> PathBuf {
        StatePaths::under(dir).search_file(project, session)
    }

    fn search_text(dir: &Path, project: &ProjectId, session: &SessionId) -> String {
        fs::read_to_string(search_file(dir, project, session)).unwrap()
    }

    fn history_len(dir: &Path, project: &ProjectId, session: &SessionId) -> u64 {
        let history = StatePaths::under(dir).history_file(project, session);
        fs::metadata(history).unwrap().len()
    }

    /// The lines of the search file of `session` after its header, which must record the
    /// length of the whole history.
    fn indexed(dir: &Path, project: &ProjectId, session: &SessionId) -> String {
        let text = search_text(dir, project, session);
        let header = search_text::header(history_len(dir, project, session));
        text.strip_prefix(&header)
            .unwrap_or_else(|| panic!("{text:?} does not start with {header:?}"))
            .to_owned()
    }

    /// Writes the search file of `session` as `lines` under a header that records `covered`.
    fn write_search(dir: &Path, session: &(ProjectId, SessionId), covered: u64, lines: &str) {
        let file = search_file(dir, &session.0, &session.1);
        fs::write(file, format!("{}{lines}", search_text::header(covered))).unwrap();
    }

    /// Waits up to ten seconds for the next event, which must be
    /// [`StoreEvent::SearchIndexed`].
    fn wait_indexed(receiver: &mut UnboundedReceiver<StoreEvent>) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(event) = receiver.try_recv() {
                assert!(matches!(event, StoreEvent::SearchIndexed), "{event:?}");
                return;
            }
            assert!(Instant::now() < deadline, "no SearchIndexed in time");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Appends `records` to the history of `session` the way a run that wrote no search file
    /// leaves it: one that crashed before, or an older Partitur.
    fn append_history(dir: &Path, session: &(ProjectId, SessionId), records: &[TranscriptRecord]) {
        let store = FileStore::new(StatePaths::under(dir));
        for record in records {
            store
                .append_record(session.0.clone(), session.1.clone(), record)
                .unwrap();
        }
    }

    /// Writes `records` as the history of a new session, the way an earlier run left it.
    fn history(dir: &Path, records: &[TranscriptRecord]) -> (ProjectId, SessionId) {
        let session = (ProjectId::new(), SessionId::new());
        append_history(dir, &session, records);
        session
    }

    fn tool_call() -> TranscriptRecord {
        TranscriptRecord::ToolCall {
            id: partitur_core::ToolCallId::new("call-1"),
            title: "Read".into(),
            kind: partitur_core::ToolKind::Read,
            status: partitur_core::ToolStatus::Completed,
            content: Vec::new(),
            locations: Vec::new(),
            raw_input: None,
            call_result: None,
            widget: None,
        }
    }

    #[test]
    fn an_append_writes_its_search_line() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, _receiver) = start(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());

        writer.send(say(&project, &session, user("Nginx CORS")));
        drop(writer);

        assert_eq!(indexed(dir.path(), &project, &session), "\nU nginx cors");
    }

    #[test]
    fn streamed_reply_chunks_join_on_one_line() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, _receiver) = start(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());

        writer.send(say(&project, &session, user("Go")));
        writer.send(say(&project, &session, reply("ab")));
        writer.send(say(&project, &session, reply("cd")));
        writer.send(say(&project, &session, user("Again")));
        drop(writer);

        assert_eq!(
            indexed(dir.path(), &project, &session),
            "\nU go\nA abcd\nU again"
        );
    }

    #[test]
    fn a_record_that_is_not_searched_closes_the_reply_line() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, _receiver) = start(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());

        writer.send(say(&project, &session, reply("ab")));
        writer.send(append(&project, &session, "a notice"));
        writer.send(say(&project, &session, reply("cd")));
        drop(writer);

        assert_eq!(indexed(dir.path(), &project, &session), "\nA ab\nA cd");
    }

    #[test]
    fn a_record_that_is_not_searched_leaves_the_file_alone_until_a_restart_catches_up() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, _receiver) = start(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());
        writer.send(say(&project, &session, user("a")));
        let before = writer
            .store()
            .load_projects()
            .map(|_| fs::read(search_file(dir.path(), &project, &session)).unwrap());

        writer.send(append(&project, &session, "a notice"));
        writer.send(say(&project, &session, tool_call()));
        drop(writer);

        assert_eq!(
            fs::read(search_file(dir.path(), &project, &session)).unwrap(),
            before.unwrap()
        );
        let (_writer, mut receiver) = start_indexing(dir.path());
        wait_indexed(&mut receiver);
        assert_eq!(indexed(dir.path(), &project, &session), "\nU a");
    }

    #[test]
    fn a_missing_search_file_is_rebuilt_from_the_history_before_appending() {
        let dir = tempfile::tempdir().unwrap();
        let (project, session) = history(dir.path(), &[user("Old"), reply("Answer")]);
        let mut writer = writer(dir.path());

        writer.append(&project, &session, &reply("ab")).unwrap();
        writer.append(&project, &session, &reply("cd")).unwrap();

        assert_eq!(
            indexed(dir.path(), &project, &session),
            "\nU old\nA answerabcd"
        );
    }

    #[test]
    fn a_valid_search_file_is_appended_to_not_rebuilt() {
        let dir = tempfile::tempdir().unwrap();
        let old = history(dir.path(), &[user("Old")]);
        write_search(
            dir.path(),
            &old,
            history_len(dir.path(), &old.0, &old.1),
            "\nU kept",
        );
        let (writer, _receiver) = start(dir.path());

        writer.send(say(&old.0, &old.1, user("New")));
        drop(writer);

        assert_eq!(indexed(dir.path(), &old.0, &old.1), "\nU kept\nU new");
    }

    #[test]
    fn a_file_with_another_header_is_rebuilt() {
        let dir = tempfile::tempdir().unwrap();
        for stale in ["partitur-search 0\nU stale", "partitur-search 1\nU stale"] {
            let (project, session) = history(dir.path(), &[user("Old")]);
            fs::write(search_file(dir.path(), &project, &session), stale).unwrap();
            let mut writer = writer(dir.path());

            writer.append(&project, &session, &user("New")).unwrap();

            assert_eq!(indexed(dir.path(), &project, &session), "\nU old\nU new");
        }
    }

    #[test]
    fn the_header_records_the_covered_length_only_on_its_own_line() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("search.txt");
        let header = search_text::header(5);
        for (text, covered) in [
            (header.clone(), Some(5)),
            (format!("{header}\nU x"), Some(5)),
            (format!("{header}7\nU x"), None),
            (format!("{header}7"), None),
            ("partitur-search 1\nU x".to_owned(), None),
            (String::new(), None),
        ] {
            fs::write(&file, &text).unwrap();
            assert_eq!(recorded(&file), covered, "{text:?}");
        }
        assert_eq!(recorded(&dir.path().join("missing.txt")), None);
    }

    #[test]
    fn appends_a_crash_kept_from_the_search_file_are_caught_up_at_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let old = history(dir.path(), &[user("Old")]);
        write_search(
            dir.path(),
            &old,
            history_len(dir.path(), &old.0, &old.1),
            "\nU kept",
        );
        append_history(dir.path(), &old, &[user("Lost")]);
        let (_writer, mut receiver) = start_indexing(dir.path());

        wait_indexed(&mut receiver);

        assert_eq!(indexed(dir.path(), &old.0, &old.1), "\nU kept\nU lost");
    }

    #[test]
    fn appends_of_an_older_partitur_are_caught_up_at_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, _receiver) = start(dir.path());
        let session = (ProjectId::new(), SessionId::new());
        writer.send(say(&session.0, &session.1, reply("Before")));
        drop(writer);
        // An older Partitur appends without touching the search file.
        append_history(
            dir.path(),
            &session,
            &[reply("ab"), reply("cd"), tool_call(), user("Next")],
        );
        let (_writer, mut receiver) = start_indexing(dir.path());

        wait_indexed(&mut receiver);

        // What was appended starts a line of its own.
        assert_eq!(
            indexed(dir.path(), &session.0, &session.1),
            "\nA before\nA abcd\nU next"
        );
    }

    #[test]
    fn the_first_append_of_a_run_catches_up_first() {
        let dir = tempfile::tempdir().unwrap();
        let old = history(dir.path(), &[user("Old")]);
        write_search(
            dir.path(),
            &old,
            history_len(dir.path(), &old.0, &old.1),
            "\nU kept",
        );
        append_history(dir.path(), &old, &[user("Lost")]);
        let mut writer = writer(dir.path());

        writer.append(&old.0, &old.1, &reply("ab")).unwrap();
        writer.append(&old.0, &old.1, &reply("cd")).unwrap();

        assert_eq!(
            indexed(dir.path(), &old.0, &old.1),
            "\nU kept\nU lost\nA abcd"
        );
    }

    #[test]
    fn a_file_that_covers_nothing_gets_the_whole_history_appended() {
        let dir = tempfile::tempdir().unwrap();
        let old = history(dir.path(), &[user("Old")]);
        write_search(dir.path(), &old, 0, "\nU kept");

        let open = sync(&StatePaths::under(dir.path()), &old.0, &old.1).unwrap();

        assert_eq!(open, Some('U'));
        assert_eq!(indexed(dir.path(), &old.0, &old.1), "\nU kept\nU old");
    }

    #[test]
    fn a_file_that_covers_the_whole_history_is_left_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let old = history(dir.path(), &[user("Old")]);
        write_search(
            dir.path(),
            &old,
            history_len(dir.path(), &old.0, &old.1),
            "\nU kept",
        );

        let open = sync(&StatePaths::under(dir.path()), &old.0, &old.1).unwrap();

        assert_eq!(open, None);
        assert_eq!(indexed(dir.path(), &old.0, &old.1), "\nU kept");
    }

    #[test]
    fn a_file_that_covers_more_than_the_history_is_rebuilt() {
        let dir = tempfile::tempdir().unwrap();
        let old = history(dir.path(), &[user("Old")]);
        let length = history_len(dir.path(), &old.0, &old.1);
        write_search(dir.path(), &old, length + 1, "\nU stale");
        let (_writer, mut receiver) = start_indexing(dir.path());

        wait_indexed(&mut receiver);

        assert_eq!(indexed(dir.path(), &old.0, &old.1), "\nU old");
    }

    #[test]
    fn a_rest_that_does_not_start_at_a_line_boundary_is_rebuilt() {
        let dir = tempfile::tempdir().unwrap();
        let old = history(dir.path(), &[user("Old"), user("More")]);
        let length = history_len(dir.path(), &old.0, &old.1);
        write_search(dir.path(), &old, length - 1, "\nU stale");
        let (_writer, mut receiver) = start_indexing(dir.path());

        wait_indexed(&mut receiver);

        assert_eq!(indexed(dir.path(), &old.0, &old.1), "\nU old\nU more");
    }

    #[test]
    fn a_line_of_the_rest_that_does_not_parse_is_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let old = history(dir.path(), &[user("Old")]);
        write_search(
            dir.path(),
            &old,
            history_len(dir.path(), &old.0, &old.1),
            "\nU stale",
        );
        let file = StatePaths::under(dir.path()).history_file(&old.0, &old.1);
        let mut bytes = fs::read(&file).unwrap();
        bytes.extend_from_slice(b"{\"UserText\":7}\n");
        fs::write(&file, bytes).unwrap();
        append_history(dir.path(), &old, &[user("After")]);
        let (_writer, mut receiver) = start_indexing(dir.path());

        wait_indexed(&mut receiver);

        assert_eq!(indexed(dir.path(), &old.0, &old.1), "\nU stale\nU after");
    }

    #[test]
    fn only_sessions_whose_file_does_not_cover_the_whole_history_are_missing() {
        let dir = tempfile::tempdir().unwrap();
        let current = history(dir.path(), &[user("One")]);
        let length = history_len(dir.path(), &current.0, &current.1);
        write_search(dir.path(), &current, length, "\nU one");
        let behind = history(dir.path(), &[user("Two")]);
        write_search(dir.path(), &behind, 0, "");
        let without = history(dir.path(), &[user("Three")]);

        let mut found = missing(&StatePaths::under(dir.path()));

        found.sort_by_key(|(_, session)| session.to_string());
        let mut expected = vec![behind, without];
        expected.sort_by_key(|(_, session)| session.to_string());
        assert_eq!(found, expected);
    }

    #[test]
    fn backfill_builds_missing_files_and_reports_indexed() {
        let dir = tempfile::tempdir().unwrap();
        let first = history(dir.path(), &[user("One")]);
        let second = history(dir.path(), &[user("Two"), reply("Yes")]);
        let (_writer, mut receiver) = start_indexing(dir.path());

        wait_indexed(&mut receiver);

        assert_eq!(indexed(dir.path(), &first.0, &first.1), "\nU one");
        assert_eq!(indexed(dir.path(), &second.0, &second.1), "\nU two\nA yes");
    }

    #[test]
    fn a_writer_never_told_to_backfill_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let old = history(dir.path(), &[user("One")]);
        let (writer, mut receiver) =
            FileWriter::start(FileStore::new(StatePaths::under(dir.path()))).unwrap();

        thread::sleep(Duration::from_millis(50));

        assert_eq!(events(&writer, &mut receiver), []);
        assert!(!search_file(dir.path(), &old.0, &old.1).exists());
    }

    #[test]
    fn indexed_is_reported_once_when_nothing_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, mut receiver) = start_indexing(dir.path());
        writer.backfill_trigger().start();

        wait_indexed(&mut receiver);
        writer.backfill_trigger().start();
        writer.send(say(&ProjectId::new(), &SessionId::new(), user("x")));
        writer.store().load_projects().unwrap();
        drop(writer);

        assert_eq!(receiver.try_recv().ok(), None);
    }

    #[test]
    fn backfill_skips_a_history_it_cannot_read() {
        let dir = tempfile::tempdir().unwrap();
        let (project, broken) = (ProjectId::new(), SessionId::new());
        // A folder where the history belongs, which cannot be read as a file.
        let folder = StatePaths::under(dir.path()).history_file(&project, &broken);
        fs::create_dir_all(&folder).unwrap();
        let valid = history(dir.path(), &[user("Fine")]);
        let (_writer, mut receiver) = start_indexing(dir.path());

        wait_indexed(&mut receiver);

        assert!(!search_file(dir.path(), &project, &broken).exists());
        assert_eq!(indexed(dir.path(), &valid.0, &valid.1), "\nU fine");
    }

    #[test]
    fn backfill_leaves_deleted_written_and_vanished_sessions_alone() {
        let dir = tempfile::tempdir().unwrap();
        let deleted = history(dir.path(), &[user("Gone")]);
        let written = history(dir.path(), &[user("Kept")]);
        write_search(dir.path(), &written, 0, "");
        let vanished = (ProjectId::new(), SessionId::new());
        let mut writer = writer(dir.path());
        writer.deleted.insert(deleted.1.clone());
        writer.open_search.insert(written.1.clone(), None);
        writer.pending = Some(vec![deleted.clone(), written.clone(), vanished.clone()]);

        writer.backfill_one();
        writer.backfill_one();
        writer.backfill_one();

        assert!(!search_file(dir.path(), &deleted.0, &deleted.1).exists());
        assert_eq!(
            search_text(dir.path(), &written.0, &written.1),
            search_text::header(0)
        );
        let folder = StatePaths::under(dir.path()).session_dir(&vanished.0, &vanished.1);
        assert!(!folder.exists());
    }

    #[test]
    fn an_append_after_delete_writes_no_search_file() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, _receiver) = start(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());

        writer.send(StoreCommand::Delete {
            project: project.clone(),
            session: session.clone(),
        });
        writer.send(say(&project, &session, user("late")));
        drop(writer);

        let folder = StatePaths::under(dir.path()).session_dir(&project, &session);
        assert!(!folder.exists());
    }

    #[test]
    fn a_search_file_that_cannot_be_rebuilt_fails_quietly() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, mut receiver) = start(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());
        // A folder where the rebuilt file is written first, so the rebuild cannot be written.
        let file = search_file(dir.path(), &project, &session);
        fs::create_dir_all(file.with_added_extension("tmp")).unwrap();

        writer.send(say(&project, &session, user("kept")));

        assert_eq!(events(&writer, &mut receiver), []);
        assert!(!file.exists());
        assert_eq!(
            writer.store().load_records(project, session).unwrap(),
            [user("kept")]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_search_file_that_fails_a_write_is_removed_and_rebuilt_later() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = writer(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());
        writer.append(&project, &session, &user("one")).unwrap();
        let file = search_file(dir.path(), &project, &session);
        fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink("/dev/full", &file).unwrap();

        writer.append(&project, &session, &user("two")).unwrap();
        assert!(fs::symlink_metadata(&file).is_err());

        writer.append(&project, &session, &user("three")).unwrap();
        assert_eq!(
            indexed(dir.path(), &project, &session),
            "\nU one\nU two\nU three"
        );
    }

    #[test]
    fn the_writer_stops_when_every_sender_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        for backfill in [Backfill::Waiting, Backfill::Running, Backfill::Done] {
            let mut writer = writer(dir.path());
            writer.backfill = backfill;
            let (jobs, inbox) = mpsc::channel::<Job>();
            drop(jobs);

            writer.run(&inbox);
        }
    }

    #[test]
    fn the_queued_store_saves_the_dismissed_update() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, _receiver) = start(dir.path());

        writer.store().save_dismissed_update("0.9.0").unwrap();

        assert_eq!(
            writer.store().load_dismissed_update().unwrap(),
            Some("0.9.0".to_owned())
        );
    }

    #[test]
    fn a_failed_update_write_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, mut receiver) = start(dir.path());
        // A folder where the file belongs, so it cannot be replaced.
        fs::create_dir(StatePaths::under(dir.path()).update_file()).unwrap();

        writer.send(StoreCommand::SaveDismissedUpdate("0.7.0".into()));

        let events = events(&writer, &mut receiver);
        assert!(
            matches!(
                events.as_slice(),
                [StoreEvent::Failed { command: "save update", session: None, error }]
                    if matches!(**error, StoreError::Io { .. })
            ),
            "{events:?}"
        );
    }

    fn save_draft(project: &ProjectId, session: &SessionId, text: &str) -> StoreCommand {
        StoreCommand::SaveDraft {
            project: project.clone(),
            session: session.clone(),
            draft: PromptDraft {
                text: text.into(),
                attachments: Vec::new(),
            },
        }
    }

    #[test]
    fn a_draft_is_saved_through_the_queue() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, mut receiver) = start(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());

        writer.send(save_draft(&project, &session, "hi"));

        assert_eq!(events(&writer, &mut receiver), []);
        let loaded = writer.store().load_prompt_draft(project, session).unwrap();
        assert_eq!(loaded.text, "hi");
    }

    #[test]
    fn the_queued_store_saves_and_loads_a_draft_in_queue_order() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, _receiver) = start(dir.path());
        let store = writer.store();
        let (project, session) = (ProjectId::new(), SessionId::new());
        let draft = PromptDraft {
            text: "sync".into(),
            attachments: Vec::new(),
        };

        store
            .save_prompt_draft(project.clone(), session.clone(), &draft)
            .unwrap();
        assert_eq!(
            store
                .load_prompt_draft(project.clone(), session.clone())
                .unwrap(),
            draft
        );
        writer.send(save_draft(&project, &session, "queued"));

        assert_eq!(
            store.load_prompt_draft(project, session).unwrap().text,
            "queued"
        );
    }

    #[test]
    fn a_draft_queued_after_a_delete_does_not_bring_the_session_back() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, mut receiver) = start(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());
        let folder = StatePaths::under(dir.path()).session_dir(&project, &session);

        writer.send(save_draft(&project, &session, "before"));
        writer.send(StoreCommand::Delete {
            project: project.clone(),
            session: session.clone(),
        });
        writer.send(save_draft(&project, &session, "after"));

        assert_eq!(events(&writer, &mut receiver), []);
        assert!(!folder.exists());
    }

    #[test]
    fn a_failed_draft_save_reports_save_draft() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, mut receiver) = start(dir.path());
        let (project, session) = (ProjectId::new(), SessionId::new());
        // A file where the session's folder belongs, so the draft cannot be written.
        let folder = StatePaths::under(dir.path()).session_dir(&project, &session);
        fs::create_dir_all(folder.parent().unwrap()).unwrap();
        fs::write(&folder, "in the way").unwrap();

        writer.send(save_draft(&project, &session, "lost"));

        let events = events(&writer, &mut receiver);
        assert!(
            matches!(
                events.as_slice(),
                [StoreEvent::Failed { command: "save draft", session: Some(failed), .. }]
                    if *failed == session
            ),
            "{events:?}"
        );
    }
}
