//! The [`AcpBackend`]: a tokio runtime on its own thread that owns one adapter process per
//! session, started from the config of the backend the session was opened on.
//!
//! [`Backend`] methods only queue a [`Command`] and return. The runtime thread routes each
//! command to the session it names, and every session's connection reports back through the
//! event channel handed out by [`AcpBackend::start`] or given to
//! [`AcpBackend::start_deferred`]. Only this crate names tokio: the event receiver is a plain
//! `futures` stream.
//!
//! The backends may also be resolved after the runtime started, with
//! [`AcpBackend::start_deferred`]: its resolver runs on a thread of its own, and until it
//! delivers, the runtime holds every open in the order it arrived while it still serves closes
//! and shutdown at once. A held open whose session is closed is dropped, shutdown drops every
//! held open without waiting for the resolver, and once the backends are known the held opens
//! run in order. A held open's session is not live, so the backend refuses its prompts and
//! other session commands as it does for any session that is not open; one that still reaches
//! the runtime is dropped, as is any command for a session that was never opened. A backend
//! that failed to resolve fails each open on it with the reason it failed for, and a resolver
//! that panics leaves every backend unconfigured.
//!
//! A close silences its session at once, on the caller's thread, before it is queued: once
//! [`Backend::close_session`] returned, the connection the session had reports nothing more,
//! however long the runtime takes to end it.
//!
//! While it runs, the runtime takes newly resolved backends through a [`Reconfigurer`]: every
//! session opened afterwards starts from them, as does an open still held for a pending
//! resolution, which is then ignored. A session already opened keeps the adapter and config it
//! started with.
//!
//! Every session is opened with the URL of its tools, which the backend looks up with the
//! function handed to [`AcpBackend::start`]; the backend serves no tools itself, but it holds the
//! guard of whoever does and drops it only after every adapter was told to stop and the runtime
//! thread ended.
//!
//! Once the backends are known, and before any session's adapter starts, the runtime prepares
//! each backend's instructions folder, once per folder, with [`prepare_instructions`]: every
//! Partitur process keeps its connections' folders in a run folder of its own,
//! `sessions/<process id>/`, and holds a lock on the run folder's lock file until it exits. Preparing removes from `sessions/` the run folders whose lock nobody holds any
//! more, and whatever else lies there, but keeps those of a Partitur still running, such as one
//! started inside a session of another on the same data folder. It also removes the per-role
//! folders and the shared file earlier versions wrote, only logging what cannot be removed.
//! Each connection then writes its session's text, Partitur's system text followed by its tool
//! guide ([`crate::delivery::session_text`]), to a folder of its own in the run folder
//! ([`session_folder`]) before its adapter starts, names it to the adapter, and removes it once
//! it ended, so a newer connection of the same session keeps its own. A folder that cannot be
//! prepared, or a connection's folder that cannot be written, is logged, the session is told so
//! with a notice once it is reported, and its text reaches the agent another way
//! ([`crate::delivery`]).

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::fs::{self, File, TryLockError};
use std::hash::BuildHasher;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use futures::channel::mpsc as event_channel;
use partitur_core::{
    AgentUpdate, Backend, BackendError, BackendEvent, BackendId, BackendSessionId, ConfigId,
    ConfigValueId, Machine, MachinePath, PermissionId, PermissionOptionId, PromptContent,
    RequestId, SessionFailure, SessionId, SessionSetup, ToolEndpoint, ToolEndpoints,
};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};
use tokio::task::{self, JoinError, JoinSet};
use tokio::time::{Instant, sleep_until};

use crate::agent::{AgentKind, gemini};
use crate::connection::{Open, SessionCommand, SessionStart};
use crate::delivery::session_text;
use crate::permissions::PermissionIds;

/// Names the runtime thread and its workers, so they are recognizable in a debugger.
const THREAD_NAME: &str = "partitur-acp";
/// Names the thread that resolves the backends of [`AcpBackend::start_deferred`].
const RESOLVE_THREAD_NAME: &str = "acp-resolve";
/// Sessions spend their time waiting on pipes; two workers keep one busy session from
/// stalling the others.
const WORKER_THREADS: usize = 2;
/// How long shutdown waits for sessions to close their adapters before abandoning them.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// The npm package of the Claude Code ACP adapter Partitur is built against, pinned to the
/// version it was tested with; bump it deliberately.
pub const ADAPTER_PACKAGE: &str = "@agentclientprotocol/claude-agent-acp@0.120.1";
/// The command the adapter package installs.
pub const ADAPTER_COMMAND: &str = "claude-agent-acp";

/// The file in a connection's folder that holds the session's text, Partitur's system text
/// followed by its tool guide; agents such as GitHub Copilot CLI inline every plain
/// `*.instructions.md` of the folder.
pub const INSTRUCTIONS_FILE: &str = "partitur.instructions.md";

/// The sending half of the event channel every session reports through.
pub(crate) type Events = event_channel::UnboundedSender<BackendEvent>;

/// How to start each backend's adapter, or why it cannot be started, by backend id.
pub type Resolution = HashMap<BackendId, Result<AcpConfig, SessionFailure>>;

/// The resolved backends as the runtime keeps them.
type Backends = HashMap<BackendId, Result<Arc<AcpConfig>, SessionFailure>>;

/// The number every connection is given when it is opened, so a session's newer connection is
/// told apart from the one it replaced. No two connections of one process share a number, also
/// those of different backends: it names the folder of the connection's instructions, and the
/// backends of one process keep those in the same run folder.
pub(crate) type Generation = u64;

/// The next connection's number.
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(0);

/// The folder under an instructions folder that holds a run folder per running Partitur, each
/// with one folder per open connection.
pub(crate) const SESSIONS_FOLDER: &str = "sessions";
/// The file in a run folder its Partitur holds an exclusive lock on while it runs.
pub(crate) const LOCK_FILE: &str = ".lock";
/// How often [`hold_run_folder`] tries to create and lock the lock file of this process's run
/// folder before it gives up on a lock file that keeps being removed or locked by another; it
/// waits 1 ms after the first failed attempt and twice as long after each next one, 127 ms in
/// all.
const LOCK_ATTEMPTS: u32 = 8;

/// The locked lock files of this process's run folders, by canonical instructions folder,
/// each held until the process exits: the run folder is named after the process, so letting
/// go of its lock any earlier gains nothing. A second handle of a lock file conflicts with the
/// first even in the same process, so a folder is locked only once.
static HELD: LazyLock<Mutex<HashMap<PathBuf, File>>> = LazyLock::new(Mutex::default);
/// The per-role folders earlier versions wrote under an instructions folder.
pub(crate) const ROLE_FOLDERS: [&str; 3] = ["plain", "orchestrator", "child"];

/// A session's current connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Current {
    /// The connection's number.
    generation: Generation,
    /// Whether the connection reported the session, so the core may command it.
    live: bool,
}

/// Every session's current connection.
#[derive(Debug, Default)]
struct Registry {
    current: HashMap<SessionId, Current>,
}

/// Each session's current connection, shared by the runtime and every connection.
///
/// Opening a connection makes it its session's current one, which silences an older
/// connection of that session for good: whatever the older one still reports is dropped,
/// including how it ends. Forgetting a session silences its current connection the same way;
/// a close does so as soon as it is asked for, and again when the runtime takes it.
/// A session is live from the moment its current connection reports
/// it until that connection ends, so [`AcpBackend`] can reject commands for unknown sessions
/// synchronously.
#[derive(Debug, Clone, Default)]
pub(crate) struct Connections(Arc<Mutex<Registry>>);

impl Connections {
    /// Makes a new connection, not yet live, the current one of `session` and returns the
    /// reporter it sends its events through.
    pub(crate) fn claim(&self, session: SessionId, events: Events) -> Reporter {
        let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
        lock(&self.0).current.insert(
            session.clone(),
            Current {
                generation,
                live: false,
            },
        );
        Reporter {
            session,
            generation,
            connections: self.clone(),
            events,
            tools: ToolEndpoint::default(),
        }
    }

    /// Forgets `session`'s current connection, so nothing it still reports reaches the core
    /// and the session is no longer live.
    pub(crate) fn forget(&self, session: &SessionId) {
        lock(&self.0).current.remove(session);
    }

    /// Whether `session`'s current connection has reported it and is still up.
    pub(crate) fn is_live(&self, session: &SessionId) -> bool {
        lock(&self.0)
            .current
            .get(session)
            .is_some_and(|current| current.live)
    }
}

/// Sends one connection's events to the core while it is its session's current connection;
/// once a newer connection of the session was opened it sends nothing.
///
/// Every event is sent with the registry locked, so none slips past a replacement.
///
/// Whatever the agent says ends up in the session's transcript, which other sessions may read,
/// and in what the user is shown. So no event leaves with the token of the session's tools in
/// it, wherever the agent put it: a message that names its tool server, a tool call's output,
/// the text its process ended with ([`Reporter::keeping`]).
#[derive(Debug, Clone)]
pub(crate) struct Reporter {
    session: SessionId,
    generation: Generation,
    connections: Connections,
    events: Events,
    /// The session's tools, whose token no event may hold.
    tools: ToolEndpoint,
}

/// `event` without the token of `tools`: the token and every piece of it in any of its texts
/// replaced as [`ToolEndpoint::redacted`] does. An event that holds none is returned as it is.
fn without_token(tools: &ToolEndpoint, event: BackendEvent) -> BackendEvent {
    // The token is hexadecimal digits, which JSON writes as they are, so it is found and
    // replaced in the event's JSON, whichever of its fields it is in.
    serde_json::to_string(&event)
        .ok()
        .map(|json| (tools.redacted(&json), json))
        .filter(|(cleared, json)| cleared != json)
        .and_then(|(cleared, _)| serde_json::from_str(&cleared).ok())
        .unwrap_or(event)
}

impl Reporter {
    /// This reporter, keeping the token of `tools` out of every event it sends.
    pub(crate) fn keeping(mut self, tools: &ToolEndpoint) -> Self {
        self.tools = tools.clone();
        self
    }

    /// `event` without the token of the session's tools.
    fn cleared(&self, event: BackendEvent) -> BackendEvent {
        without_token(&self.tools, event)
    }

    /// The session this connection belongs to.
    pub(crate) fn session(&self) -> &SessionId {
        &self.session
    }

    /// This connection's number.
    pub(crate) fn generation(&self) -> Generation {
        self.generation
    }

    /// This connection's entry in `registry`, while it is the session's current one.
    fn current<'a>(&self, registry: &'a mut Registry) -> Option<&'a mut Current> {
        registry
            .current
            .get_mut(&self.session)
            .filter(|current| current.generation == self.generation)
    }

    /// Reports `update` for the session.
    ///
    /// The token is cleared from the event before the registry is locked: every connection
    /// shares that lock, and clearing writes the whole event out as JSON.
    pub(crate) fn update(&self, update: AgentUpdate) {
        let event = self.cleared(BackendEvent::Update {
            session: self.session.clone(),
            update,
        });
        let mut registry = lock(&self.connections.0);
        if self.current(&mut registry).is_some() {
            emit(&self.events, event);
        }
    }

    /// Makes the session live and sends `opened`, its created or loaded event; returns
    /// whether it did, which a replaced connection does not.
    pub(crate) fn go_live(&self, opened: BackendEvent) -> bool {
        let opened = self.cleared(opened);
        let mut registry = lock(&self.connections.0);
        let Some(current) = self.current(&mut registry) else {
            return false;
        };
        current.live = true;
        emit(&self.events, opened);
        true
    }

    /// Forgets the session once this connection ended and sends the event `ending` builds
    /// from whether the session was live, if any. A replaced connection leaves its
    /// successor alone and sends nothing.
    pub(crate) fn retire(&self, ending: impl FnOnce(bool) -> Option<BackendEvent>) {
        let mut registry = lock(&self.connections.0);
        let Some(current) = self.current(&mut registry) else {
            return;
        };
        let live = current.live;
        registry.current.remove(&self.session);
        // Cleared and sent under the lock, unlike an update: the event depends on what the
        // registry held, it must reach the core before a successor's first event, and a
        // connection ends once.
        if let Some(event) = ending(live) {
            emit(&self.events, self.cleared(event));
        }
    }
}

/// Locks `mutex`, recovering the data when another thread panicked while holding it: every
/// value guarded in this crate stays consistent between statements.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sends `event` to the core; an event nobody listens for any more is dropped.
pub(crate) fn emit(events: &Events, event: BackendEvent) {
    if events.unbounded_send(event).is_err() {
        tracing::debug!("the event receiver is gone, dropping an event");
    }
}

/// How the agent's reasoning reaches Partitur.
///
/// Sets `CLAUDE_CODE_THINKING_DISPLAY` on every adapter process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThinkingDisplay {
    /// Reasoning arrives as summarized thought chunks.
    #[default]
    Summarized,
    /// Reasoning is not sent.
    Omitted,
}

impl ThinkingDisplay {
    /// The value of `CLAUDE_CODE_THINKING_DISPLAY` for this setting.
    pub(crate) fn env_value(self) -> &'static str {
        match self {
            Self::Summarized => "summarized",
            Self::Omitted => "omitted",
        }
    }
}

/// How to start the ACP adapter process, once per session.
#[derive(Debug, Clone)]
pub struct AcpConfig {
    /// The program to run.
    pub command: PathBuf,
    /// The program's arguments.
    pub args: Vec<String>,
    /// Extra environment variables for the process, on top of the inherited environment.
    pub env: Vec<(String, String)>,
    /// How the agent's reasoning is reported.
    pub thinking_display: ThinkingDisplay,
    /// The instructions folder, under which each connection's folder is written with its
    /// session's text. A connection's folder is named to the adapter in
    /// `COPILOT_CUSTOM_INSTRUCTIONS_DIRS` for agents that read the text from there. `None`
    /// names no folder.
    pub instructions_dir: Option<PathBuf>,
    /// The agent the program runs, when the configured command names one
    /// ([`AgentKind::of_command`]). Only that agent's environment, `initialize` `_meta` and
    /// arguments are then applied before the process starts; `None` applies every agent's,
    /// as the agent is only known once it answered `initialize`.
    pub agent: Option<AgentKind>,
}

impl Default for AcpConfig {
    /// Runs the pinned Claude Code adapter [`ADAPTER_PACKAGE`] through `npx`, with
    /// summarized thinking.
    fn default() -> Self {
        Self {
            command: PathBuf::from("npx"),
            args: vec!["--yes".to_owned(), ADAPTER_PACKAGE.to_owned()],
            env: Vec::new(),
            thinking_display: ThinkingDisplay::Summarized,
            instructions_dir: None,
            agent: Some(AgentKind::Claude),
        }
    }
}

/// Why the backend could not start.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum AcpError {
    /// No backend was configured, so no session could ever be opened.
    #[error("no backend is configured")]
    NoBackends,
    /// The runtime thread could not be spawned.
    #[error("failed to spawn the ACP runtime thread")]
    Spawn(#[source] io::Error),
    /// The async runtime could not be built.
    #[error("failed to build the ACP runtime")]
    Runtime(#[source] io::Error),
    /// Partitur's instructions folder could not be prepared or written.
    #[error("failed to write Partitur's instructions")]
    Instructions(#[source] io::Error),
}

/// The folder under the instructions folder `dir` that holds the instructions of `session`'s
/// connection `generation`, in this process's run folder ([`run_folder`]):
/// `sessions/<process id>/<session>.<generation>`.
#[must_use]
pub(crate) fn session_folder(dir: &Path, session: &SessionId, generation: Generation) -> PathBuf {
    run_folder(dir).join(format!("{session}.{generation}"))
}

/// The run folder of this process under the instructions folder `dir`, which holds its
/// connections' folders: `sessions/<process id>`.
#[must_use]
fn run_folder(dir: &Path) -> PathBuf {
    dir.join(SESSIONS_FOLDER)
        .join(std::process::id().to_string())
}

/// Prepares the instructions folder `dir` for the sessions' folders: creates its `sessions/`
/// and removes from it every run folder (`sessions/<process id>`) whose lock nobody holds,
/// its Partitur being gone, and every entry without a lock file, but keeps the run folders of
/// every Partitur still running; then removes the per-role folders and the file all roles once
/// shared directly in `dir`, which earlier versions wrote. What cannot be removed is only
/// logged: no agent is pointed at it any more. Last it creates this process's own run folder
/// and locks it, unless this process holds its lock already; the lock is held until the
/// process exits, which tells every other Partitur to keep the run folder. It also logs a warning when the
/// platform's Gemini CLI system settings cannot be used, and when the platform's system admin
/// policies folder holds `.toml` files, as Gemini CLI then ignores the policy written into a
/// session's folder ([`write_session_folder`]).
///
/// # Errors
///
/// Returns [`AcpError::Instructions`] when `sessions/` cannot be created or read, or the run
/// folder cannot be created or locked.
pub fn prepare_instructions(dir: &Path) -> Result<(), AcpError> {
    let path = gemini::base_settings_path(std::env::var_os(gemini::SETTINGS_VAR));
    platform_settings(&path, fs::read(&path));
    warn_of_admin_policies(&gemini::platform_policies_dir());
    let sessions = dir.join(SESSIONS_FOLDER);
    fs::create_dir_all(&sessions).map_err(AcpError::Instructions)?;
    let own = std::process::id().to_string();
    let entries = fs::read_dir(&sessions).map_err(AcpError::Instructions)?;
    for entry in entries.flatten() {
        // A second handle of our own lock file would conflict with the one held, so our own
        // run folder is never tried.
        if entry.file_name() != own.as_str() {
            remove_unless_running(&entry.path());
        }
    }
    for role in ROLE_FOLDERS {
        let folder = dir.join(role);
        if let Some(error) = remove_any(&folder) {
            let shown = folder.display();
            tracing::warn!(folder = %shown, error = %error, "failed to remove old instructions");
        }
    }
    let old = dir.join(INSTRUCTIONS_FILE);
    if let Some(error) = remove_if_there(&old) {
        let shown = old.display();
        tracing::warn!(file = %shown, error = %error, "failed to remove the old shared instructions");
    }
    hold_run_folder(dir)
}

/// Removes `entry` of a `sessions/` folder unless it is the run folder of a Partitur still
/// running: a folder whose lock file can be locked, as its owner is gone, and anything without
/// a lock file, which no running Partitur leaves, is removed; a folder whose lock another
/// holds is kept. A lock file that cannot be tried, and what cannot be removed, are logged and
/// kept.
///
/// On Unix the lock taken is held until the folder is removed: a Partitur starting meanwhile
/// that created the lock file cannot lock it before it is gone, and then finds its lock file
/// no longer in place ([`is_in_place`]) and creates it anew. Windows cannot remove an open
/// file, so the lock is released first; a starting Partitur's lock file is safe there anyway,
/// as it is opened without sharing deletion ([`open_own_lock`]).
fn remove_unless_running(entry: &Path) {
    let shown = entry.display();
    let mut taken: Option<File> = None;
    let stale = match fs::symlink_metadata(entry) {
        Ok(metadata) if metadata.is_dir() => {
            match File::options().read(true).open(entry.join(LOCK_FILE)) {
                Ok(lock) => match lock.try_lock() {
                    Ok(()) => {
                        taken = Some(lock);
                        true
                    }
                    Err(TryLockError::WouldBlock) => false,
                    Err(TryLockError::Error(error)) => {
                        tracing::warn!(folder = %shown, error = %error, "failed to try the lock of instructions, keeping them");
                        false
                    }
                },
                Err(error) if error.kind() == io::ErrorKind::NotFound => true,
                Err(error) => {
                    tracing::warn!(folder = %shown, error = %error, "failed to open the lock of instructions, keeping them");
                    false
                }
            }
        }
        Ok(_) => true,
        Err(_) => false,
    };
    if cfg!(windows) {
        drop(taken.take());
    }
    if stale && let Some(error) = remove_any(entry) {
        tracing::warn!(folder = %shown, error = %error, "failed to remove stale instructions");
    }
    drop(taken);
}

/// Creates this process's run folder under the instructions folder `dir` and its lock file,
/// and locks it exclusively ([`lock_once`]), unless this process holds that lock already and
/// its lock file is still in its place. Another Partitur preparing the same instructions folder
/// may remove the run folder between its creation and the lock, holding the lock while it does
/// so; then the folder is created and locked once more, up to [`LOCK_ATTEMPTS`] times, with a
/// short wait growing between the attempts. [`HELD`] is locked only to look up and record the
/// lock, never across a wait, so a lock another thread of this process took meanwhile is found
/// and kept. A run folder this process locks for the first time is emptied of everything but
/// its lock file, which a process of the same id left there earlier.
///
/// # Errors
///
/// Returns [`AcpError::Instructions`] when the run folder or its lock file cannot be created
/// or locked, or kept being removed or locked by another.
fn hold_run_folder(dir: &Path) -> Result<(), AcpError> {
    let folder = run_folder(dir);
    let lock_path = folder.join(LOCK_FILE);
    fs::create_dir_all(&folder).map_err(AcpError::Instructions)?;
    let key = fs::canonicalize(dir).map_err(AcpError::Instructions)?;
    for attempt in 0..LOCK_ATTEMPTS {
        let first = match HELD
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
        {
            // A lock file removed under this process is locked afresh, keeping what is left.
            Some(file) if is_in_place(file, &lock_path).map_err(AcpError::Instructions)? => {
                return Ok(());
            }
            Some(_) => false,
            None => true,
        };
        if let Some(file) = lock_once(&folder).map_err(AcpError::Instructions)? {
            if first {
                empty_but_the_lock(&folder).map_err(AcpError::Instructions)?;
            }
            HELD.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(key, file);
            return Ok(());
        }
        if attempt + 1 < LOCK_ATTEMPTS {
            std::thread::sleep(Duration::from_millis(1 << attempt));
        }
    }
    Err(AcpError::Instructions(io::Error::other(
        "the lock file of the run folder kept being removed or locked",
    )))
}

/// Removes from this process's run folder `folder` everything but its lock file, logging
/// what cannot be removed.
///
/// # Errors
///
/// Returns the error of reading the folder.
fn empty_but_the_lock(folder: &Path) -> io::Result<()> {
    for entry in fs::read_dir(folder)?.flatten() {
        let path = entry.path();
        if entry.file_name() != LOCK_FILE
            && let Some(error) = remove_any(&path)
        {
            let shown = path.display();
            tracing::warn!(folder = %shown, error = %error, "failed to remove stale instructions");
        }
    }
    Ok(())
}

/// Creates the run folder `folder` and its lock file and tries once to lock that exclusively:
/// returns the file when it is locked and still the one at the lock file's place, `None` when
/// another holds its lock, as one removing the folder does, or it was removed after it was
/// opened.
///
/// # Errors
///
/// Returns the error of creating, opening or locking.
fn lock_once(folder: &Path) -> io::Result<Option<File>> {
    let lock_path = folder.join(LOCK_FILE);
    fs::create_dir_all(folder)?;
    let file = open_own_lock(&lock_path)?;
    match file.try_lock() {
        Ok(()) if is_in_place(&file, &lock_path)? => Ok(Some(file)),
        Ok(()) | Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

/// Opens, creating it when it is not there, the lock file at `path` for this process's lock.
///
/// # Errors
///
/// Returns the error of opening.
#[cfg(not(windows))]
fn open_own_lock(path: &Path) -> io::Result<File> {
    File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
}

/// Opens, creating it when it is not there, the lock file at `path` for this process's lock.
/// Others may open it to read and write, which is all trying its lock needs, but not delete it
/// while it is open, so the file at `path` stays the one opened ([`is_in_place`]).
///
/// # Errors
///
/// Returns the error of opening.
#[cfg(windows)]
fn open_own_lock(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    /// `FILE_SHARE_READ | FILE_SHARE_WRITE`, without `FILE_SHARE_DELETE`.
    const SHARE_READ_WRITE: u32 = 0x1 | 0x2;
    File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .share_mode(SHARE_READ_WRITE)
        .open(path)
}

/// Whether `file`, an open lock file, is still the file at `path`: on Unix the same device
/// and inode. A file removed under it is not, and neither is a file at `path` that replaced
/// it.
///
/// # Errors
///
/// Returns the error of reading either file's metadata, except that `path` is not there.
#[cfg(unix)]
fn is_in_place(file: &File, path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let open = file.metadata()?;
    match fs::metadata(path) {
        Ok(there) => Ok(open.dev() == there.dev() && open.ino() == there.ino()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Whether `file`, an open lock file, is still the file at `path`. Windows lets nobody delete
/// or replace a file this process opened without sharing deletion ([`open_own_lock`]), so it
/// is whenever `path` is there; stable std offers no file id to compare, and a creation time
/// is no proof, as Windows gives a file created in a removed one's place its creation time.
///
/// # Errors
///
/// Returns the error of reading the metadata of `path`, except that it is not there.
#[cfg(windows)]
fn is_in_place(_file: &File, path: &Path) -> io::Result<bool> {
    match fs::metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

// Elsewhere there is no known way to tell that a lock file is still the one at its path, so
// two Partiturs starting at once could leave one's run folder without a lock.
#[cfg(not(any(unix, windows)))]
compile_error!("the run folder lock needs a check that its lock file is in place on this target");

/// Writes a connection's `folder` for a session opened with `setup`, creating the folder
/// first: the session's text with the tool guide ([`session_text`]) to [`INSTRUCTIONS_FILE`],
/// whichever agent runs, and beside it Gemini CLI's settings and policy for the setup's role
/// (`gemini::SETTINGS_FILE`, `gemini::POLICY_FILE`).
/// The settings are built over the file `GEMINI_CLI_SYSTEM_SETTINGS_PATH` names in Partitur's
/// own environment, else the platform's own Gemini CLI system settings
/// (`gemini::base_settings_path`), when that file is there and holds a JSON object; what is
/// wrong with it was logged when the instructions folder was prepared. Each file is written
/// beside its place and renamed into it, so an agent never reads half of it.
///
/// # Errors
///
/// Returns the error of creating the folder or writing a file.
pub(crate) fn write_session_folder(folder: &Path, setup: &SessionSetup) -> io::Result<()> {
    fs::create_dir_all(folder)?;
    let path = gemini::base_settings_path(std::env::var_os(gemini::SETTINGS_VAR));
    let platform = settings_in(fs::read(&path)).ok().flatten();
    let files = [
        (INSTRUCTIONS_FILE, session_text(setup, true)),
        (
            gemini::SETTINGS_FILE,
            gemini::settings_content(platform.as_ref(), folder),
        ),
        (gemini::POLICY_FILE, gemini::policy_content(setup.role)),
    ];
    for (name, contents) in files {
        replace(&folder.join(name), contents.as_bytes())?;
    }
    Ok(())
}

/// Removes a connection's `folder` with everything in it; one that is gone already is no
/// error.
///
/// # Errors
///
/// Returns the error of removing a folder that is there.
pub(crate) fn remove_session_folder(folder: &Path) -> io::Result<()> {
    match fs::remove_dir_all(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

/// Removes `path`, a folder with everything in it or a file, and returns why it could not
/// when it is there.
fn remove_any(path: &Path) -> Option<io::Error> {
    let removed = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) => Err(error),
    };
    removed
        .err()
        .filter(|error| error.kind() != io::ErrorKind::NotFound)
}

/// The platform's Gemini CLI system settings from `read`, the result of reading them from
/// `path`: the JSON object the file holds; `None` when there is no such file, and, with a
/// warning, when it cannot be read or holds no JSON object.
fn platform_settings(path: &Path, read: io::Result<Vec<u8>>) -> Option<serde_json::Value> {
    settings_in(read).unwrap_or_else(|why| {
        let shown = path.display();
        tracing::warn!(file = %shown, "ignoring Gemini CLI system settings that {why}");
        None
    })
}

/// The JSON object in `read`, the result of reading a settings file: `Ok(None)` for a missing
/// file, and what is wrong as the error when it cannot be read or holds no JSON object.
fn settings_in(read: io::Result<Vec<u8>>) -> Result<Option<serde_json::Value>, String> {
    let bytes = match read {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("cannot be read: {error}")),
    };
    match serde_json::from_slice::<serde_json::Value>(&bytes) {
        Ok(settings) if settings.is_object() => Ok(Some(settings)),
        Ok(_) => Err("are no JSON object".to_owned()),
        Err(error) => Err(format!("are no JSON: {error}")),
    }
}

/// Logs a warning when the system admin policies folder `policies` holds `.toml` files
/// ([`admin_policies_in`]), as Gemini CLI then ignores Partitur's policy, and returns whether
/// it did.
fn warn_of_admin_policies(policies: &Path) -> bool {
    let present = admin_policies_in(policies);
    if present {
        let shown = policies.display();
        tracing::warn!(
            dir = %shown,
            "Gemini CLI's system admin policies folder holds policies, so Gemini CLI ignores \
             Partitur's policy and follows those"
        );
    }
    present
}

/// Whether the folder `policies` holds a file named `*.toml`; `false` when it cannot be read.
fn admin_policies_in(policies: &Path) -> bool {
    fs::read_dir(policies).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            let path = entry.path();
            path.extension()
                .is_some_and(|extension| extension == "toml")
                && path.is_file()
        })
    })
}

/// Removes `file`, and returns why it could not when it is there.
fn remove_if_there(file: &Path) -> Option<io::Error> {
    fs::remove_file(file)
        .err()
        .filter(|error| error.kind() != io::ErrorKind::NotFound)
}

/// Writes `contents` to a file of this process beside `file` and renames it over `file`,
/// removing it again when that fails.
///
/// # Errors
///
/// Returns the error of the write or the rename.
fn replace(file: &Path, contents: &[u8]) -> io::Result<()> {
    let mut name = file.file_name().unwrap_or_default().to_owned();
    name.push(format!(".{}.tmp", std::process::id()));
    let temporary = file.with_file_name(name);
    let written = fs::write(&temporary, contents).and_then(|()| fs::rename(&temporary, file));
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written
}

/// Prepares every instructions folder the configs in `backends` name, once each. Returns the
/// folders that could not be prepared, each logged.
fn prepare_every_instructions(backends: &Backends) -> HashSet<PathBuf> {
    let folders: HashSet<&PathBuf> = backends
        .values()
        .filter_map(|config| config.as_ref().ok()?.instructions_dir.as_ref())
        .collect();
    let mut unwritten = HashSet::new();
    for dir in folders {
        match prepare_instructions(dir) {
            Ok(()) => {}
            Err(error) => {
                let shown = dir.display();
                let source = std::error::Error::source(&error);
                tracing::error!(
                    dir = %shown,
                    error = %error,
                    source = ?source,
                    "failed to prepare Partitur's instructions folder"
                );
                unwritten.insert(dir.clone());
            }
        }
    }
    unwritten
}

/// A request from [`AcpBackend`] to its runtime thread.
pub(crate) enum Command {
    /// Starts an adapter process and creates or loads a session in it, replacing the
    /// session's older connection.
    Open {
        /// The backend whose adapter to start.
        backend: BackendId,
        /// The session to open.
        start: SessionStart,
        /// Where the session reaches its tools, and with which token.
        tools: ToolEndpoint,
    },
    /// A command for one open session.
    Session {
        /// The session the command is for.
        session: SessionId,
        /// What to do.
        command: SessionCommand,
    },
    /// Closes one session's connection, which ends its adapter. The connection was silenced
    /// before this was queued; one opened by a command queued earlier is silenced now.
    Close {
        /// The session to close.
        session: SessionId,
    },
    /// Replaces the backends later opens start their adapters from; sessions already opened
    /// keep theirs.
    Reconfigure(Resolution),
    /// Closes every session and stops the runtime.
    Shutdown,
}

/// Hands an [`AcpBackend`]'s runtime newly resolved backends while it runs.
///
/// Every session opened after a reconfigure starts its adapter from the new backends, and one
/// held for a still-pending resolution of [`AcpBackend::start_deferred`] does too, that
/// resolution then being ignored. A session already opened keeps the adapter and config it
/// started with.
#[derive(Debug, Clone)]
pub struct Reconfigurer {
    commands: mpsc::UnboundedSender<Command>,
}

impl Reconfigurer {
    /// Replaces the backends sessions opened from now on are started from with `resolution`,
    /// and writes their instructions folders before any of them opens. A backend `resolution`
    /// lacks is no longer configured; one that resolved to `Err(reason)` fails each later open
    /// on it with `reason`. Does nothing once the runtime stopped.
    pub fn reconfigure(&self, resolution: Resolution) {
        // A stopped runtime has no later sessions to start.
        let _ = self.commands.send(Command::Reconfigure(resolution));
    }
}

/// The ACP [`Backend`]: one adapter process per session, driven from a runtime thread.
///
/// Each session runs the adapter configured for the backend it was opened on. Opening a
/// session that already has a connection replaces that connection: the old one is closed
/// and nothing it still reports reaches the core. Closing a session does the same without a
/// successor, and silences the connection before the close returns; a session still being
/// opened closes once its adapter answered the open.
///
/// Dropping the backend shuts it down like [`AcpBackend::shutdown`]. The `tools` guard handed
/// to [`AcpBackend::start`] is dropped last, after every session's adapter was told to stop
/// and the runtime thread ended.
pub struct AcpBackend {
    commands: mpsc::UnboundedSender<Command>,
    connections: Connections,
    /// Where a session reaches its tools, by session and tool role.
    tool_endpoint: Box<dyn ToolEndpoints>,
    thread: Option<JoinHandle<()>>,
    /// What the sessions' tools need to keep running, such as the tool server behind
    /// `tool_endpoint`. Kept after the runtime's thread by [`Drop`], which joins that thread first
    /// and drops this only then, so no adapter loses its tools while it still runs. It is
    /// type-erased because this crate does not depend on whoever serves the tools.
    tools: Option<Box<dyn Send>>,
}

/// Shows the connections; the tool URL lookup is a function and is left out.
impl fmt::Debug for AcpBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AcpBackend")
            .field("connections", &self.connections)
            .finish_non_exhaustive()
    }
}

impl AcpBackend {
    /// Starts the runtime thread serving the adapters in `backends`, keyed by the backend id
    /// sessions are opened on. No adapter process runs until a session is created or loaded;
    /// opening one on an id `backends` lacks fails that request with
    /// [`BackendEvent::RequestFailed`]. Every session is opened with
    /// `tool_endpoint.endpoint(session, role)` as the place of its tools: their URL, and the
    /// token the agent is given to prove it is that session, in a header or in the URL as its
    /// profile says. Closing a session tells `tool_endpoint` to forget its token. A function
    /// from a session and its role to an endpoint will do, where there is nothing to forget.
    ///
    /// `tools` is whatever keeps those tools served, such as the tool server. The backend owns
    /// it and drops it only after it shut down, whichever way it is dropped.
    ///
    /// Returns the backend and the receiver of every [`BackendEvent`] it reports. The
    /// receiver is a `futures` stream and needs no particular async runtime.
    ///
    /// ```no_run
    /// use std::collections::HashMap;
    ///
    /// use partitur_backend_acp::{AcpBackend, AcpConfig};
    /// use partitur_core::{
    ///     Backend, BackendId, MachinePath, RequestId, SessionId, SessionSetup, ToolEndpoint,
    ///     ToolRole,
    /// };
    ///
    /// let claude = BackendId::try_from("claude")?;
    /// let backends = HashMap::from([(claude.clone(), AcpConfig::default())]);
    /// let tool_endpoint = |session: &SessionId, role: ToolRole| {
    ///     let suffix = match role {
    ///         ToolRole::Plain => "",
    ///         ToolRole::Orchestrator => "/orchestrator",
    ///         ToolRole::Child => "/child",
    ///         ToolRole::Checker => "/checker",
    ///     };
    ///     ToolEndpoint {
    ///         url: format!("http://127.0.0.1:4000/{session}{suffix}"),
    ///         token: "a-secret-of-this-session".to_owned(),
    ///     }
    /// };
    /// let (backend, events) = AcpBackend::start(backends, tool_endpoint, ())?;
    /// backend.new_session(
    ///     RequestId(1),
    ///     SessionId::new(),
    ///     &claude,
    ///     &MachinePath::local("/work"),
    ///     SessionSetup::for_role(ToolRole::Plain),
    /// )?;
    /// // `events` yields `SessionCreated`, then the session's updates.
    /// # drop(events);
    /// backend.shutdown();
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`AcpError::NoBackends`] when `backends` is empty, [`AcpError::Runtime`] when
    /// the async runtime cannot be built and [`AcpError::Spawn`] when the runtime's thread
    /// cannot be spawned.
    pub fn start<S: BuildHasher>(
        backends: HashMap<BackendId, AcpConfig, S>,
        tool_endpoint: impl ToolEndpoints,
        tools: impl Send + 'static,
    ) -> Result<(Self, event_channel::UnboundedReceiver<BackendEvent>), AcpError> {
        if backends.is_empty() {
            return Err(AcpError::NoBackends);
        }
        let resolution: Resolution = backends
            .into_iter()
            .map(|(id, config)| (id, Ok(config)))
            .collect();
        // Known before the runtime sees its first command, so no open is ever held.
        let (resolved, receiver) = oneshot::channel();
        let _ = resolved.send(resolution);
        let (events, event_receiver) = event_channel::unbounded();
        let backend = Self::launch(receiver, tool_endpoint, tools, events)?;
        Ok((backend, event_receiver))
    }

    /// Starts the runtime thread like [`AcpBackend::start`], but with backends that are only
    /// known once `resolve` returns. `resolve` runs on a thread of its own, so it may block,
    /// and the runtime does not wait for it to shut down. Until it returns, every create or
    /// load is held and runs, in the order it was queued, once the backends are known; a held
    /// one whose session is closed meanwhile is dropped. Opening a session on a backend that
    /// resolved to `Err(reason)` fails that request with [`BackendEvent::RequestFailed`]
    /// carrying `reason`, and one on a backend the resolution lacks fails as with
    /// [`AcpBackend::start`]. A `resolve` that panics resolves no backend.
    ///
    /// Unlike [`AcpBackend::start`], it makes no channel: every [`BackendEvent`] is sent on
    /// `events`, which others may send on too, such as the tool server with the tools it
    /// answers itself.
    ///
    /// # Errors
    ///
    /// Returns [`AcpError::Runtime`] when the async runtime cannot be built and
    /// [`AcpError::Spawn`] when the resolver's or the runtime's thread cannot be spawned.
    pub fn start_deferred(
        resolve: impl FnOnce() -> Resolution + Send + 'static,
        tool_endpoint: impl ToolEndpoints,
        tools: impl Send + 'static,
        events: event_channel::UnboundedSender<BackendEvent>,
    ) -> Result<Self, AcpError> {
        let (resolved, resolution) = oneshot::channel();
        std::thread::Builder::new()
            .name(RESOLVE_THREAD_NAME.to_owned())
            .spawn(move || {
                // The runtime may have stopped already; then nobody needs the backends.
                let _ = resolved.send(resolve());
            })
            .map_err(AcpError::Spawn)?;
        Self::launch(resolution, tool_endpoint, tools, events)
    }

    /// Starts the runtime thread, which learns its backends from `resolution`.
    fn launch(
        resolution: oneshot::Receiver<Resolution>,
        tool_endpoint: impl ToolEndpoints,
        tools: impl Send + 'static,
        events: event_channel::UnboundedSender<BackendEvent>,
    ) -> Result<Self, AcpError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(WORKER_THREADS)
            .thread_name(THREAD_NAME)
            .enable_all()
            .build()
            .map_err(AcpError::Runtime)?;
        let (commands, command_receiver) = mpsc::unbounded_channel();
        let connections = Connections::default();
        let thread = std::thread::Builder::new()
            .name(THREAD_NAME.to_owned())
            .spawn({
                let connections = connections.clone();
                move || {
                    runtime.block_on(run(command_receiver, resolution, events, connections));
                }
            })
            .map_err(AcpError::Spawn)?;
        Ok(Self {
            commands,
            connections,
            tool_endpoint: Box::new(tool_endpoint),
            thread: Some(thread),
            tools: Some(Box::new(tools)),
        })
    }

    /// A handle that replaces the backends later sessions are started from, which may be kept
    /// apart from the backend.
    #[must_use]
    pub fn reconfigurer(&self) -> Reconfigurer {
        Reconfigurer {
            commands: self.commands.clone(),
        }
    }

    /// Cancels every session's turn, ends every adapter process and waits for the runtime
    /// thread to finish.
    pub fn shutdown(mut self) {
        self.stop();
    }

    /// Asks the runtime to shut down and waits for its thread; does nothing the second time.
    ///
    /// The wait is bounded: the runtime gives its sessions [`SHUTDOWN_GRACE`] and then drops
    /// them, which kills their processes.
    fn stop(&mut self) {
        let Some(thread) = self.thread.take() else {
            return;
        };
        // The runtime may already be gone; then there is nothing left to stop.
        let _ = self.commands.send(Command::Shutdown);
        let _ = thread
            .join()
            .inspect_err(|_| tracing::error!("the ACP runtime thread panicked"));
    }

    /// Queues opening `start` on `backend`, with the place of its tools.
    fn open(&self, backend: &BackendId, start: SessionStart) -> Result<(), BackendError> {
        let tools = self
            .tool_endpoint
            .endpoint(&start.session, start.setup.role);
        self.send(Command::Open {
            backend: backend.clone(),
            start,
            tools,
        })
    }

    /// Queues `command` for the runtime.
    fn send(&self, command: Command) -> Result<(), BackendError> {
        self.commands.send(command).map_err(|_| unavailable())
    }

    /// Queues `command` for `session`, which must be live.
    fn send_to(&self, session: SessionId, command: SessionCommand) -> Result<(), BackendError> {
        if self.commands.is_closed() {
            return Err(unavailable());
        }
        if !self.connections.is_live(&session) {
            return Err(BackendError::UnknownSession(session));
        }
        self.send(Command::Session { session, command })
    }
}

/// The error for every command once the runtime has stopped.
fn unavailable() -> BackendError {
    BackendError::Unavailable("the ACP runtime has stopped".to_owned())
}

impl Drop for AcpBackend {
    /// Stops the runtime, which joins its thread. The guard drops after that either way, since
    /// `tools` is declared after the runtime's fields; taking it here is explicit for
    /// readability only.
    fn drop(&mut self) {
        self.stop();
        drop(self.tools.take());
    }
}

impl Backend for AcpBackend {
    fn new_session(
        &self,
        request: RequestId,
        session: SessionId,
        backend: &BackendId,
        cwd: &MachinePath,
        setup: SessionSetup,
    ) -> Result<(), BackendError> {
        self.open(
            backend,
            SessionStart {
                request,
                session,
                open: Open::New,
                cwd: cwd.on(&Machine::Local)?.to_path_buf(),
                setup,
            },
        )
    }

    fn load_session(
        &self,
        request: RequestId,
        session: SessionId,
        backend: &BackendId,
        backend_session: &BackendSessionId,
        cwd: &MachinePath,
        setup: SessionSetup,
    ) -> Result<(), BackendError> {
        self.open(
            backend,
            SessionStart {
                request,
                session,
                open: Open::Load(backend_session.clone()),
                cwd: cwd.on(&Machine::Local)?.to_path_buf(),
                setup,
            },
        )
    }

    fn prompt(&self, session: SessionId, content: Vec<PromptContent>) -> Result<(), BackendError> {
        self.send_to(session, SessionCommand::Prompt(content))
    }

    fn cancel(&self, session: SessionId) -> Result<(), BackendError> {
        self.send_to(session, SessionCommand::Cancel)
    }

    /// Queues the close for any session, live or not: one still being opened, or one the
    /// runtime does not know, is closed or ignored in the order the commands were queued.
    ///
    /// The session's token is forgotten at once, before the close is queued, so an open of the
    /// same session that follows is given a new one. Its connection is forgotten at once too:
    /// when this returns, the connection reports nothing more, and the session's commands are
    /// refused as those of an unknown session.
    fn close_session(&self, session: SessionId) -> Result<(), BackendError> {
        self.tool_endpoint.forget(&session);
        self.connections.forget(&session);
        self.send(Command::Close { session })
    }

    fn set_config(
        &self,
        session: SessionId,
        option: &ConfigId,
        value: &ConfigValueId,
    ) -> Result<(), BackendError> {
        self.send_to(
            session,
            SessionCommand::SetConfig {
                option: option.clone(),
                value: value.clone(),
            },
        )
    }

    /// Queues the answer; an answer to a request that is no longer open is logged and
    /// dropped by the session, since the user may answer after the turn ended.
    fn respond_permission(
        &self,
        session: SessionId,
        permission: PermissionId,
        option: Option<PermissionOptionId>,
    ) -> Result<(), BackendError> {
        self.send_to(
            session,
            SessionCommand::RespondPermission { permission, option },
        )
    }
}

/// The way to a session's current connection.
#[derive(Debug)]
struct Route {
    /// The connection's number.
    generation: Generation,
    /// Hands the connection its commands; dropping it closes the connection.
    sender: mpsc::UnboundedSender<SessionCommand>,
}

/// What the runtime remembers about a running session task.
#[derive(Debug)]
struct Owner {
    /// The create or load request the task answers.
    request: RequestId,
    /// The task's connection.
    reporter: Reporter,
}

/// The runtime's running sessions: their routes, their tasks and who owns each task.
#[derive(Default)]
struct Sessions {
    /// The way to each session's current connection.
    routes: HashMap<SessionId, Route>,
    /// One task per opened session.
    tasks: JoinSet<()>,
    /// What each running task answers and reports through.
    owners: HashMap<task::Id, Owner>,
    /// One counter for every connection, so a reconnected session never repeats an id.
    permission_ids: PermissionIds,
}

impl Sessions {
    /// Opens `start` on the adapter `config` describes: claims the session's connection,
    /// which silences an older one, routes the session's commands to a new task running
    /// the connection, and remembers the task's owner. Replacing the older connection's
    /// route drops its sender, which closes it. `uninstructed` says the backend's
    /// instructions folder could not be prepared, so the session tells the user.
    fn spawn_session(
        &mut self,
        connections: &Connections,
        events: &Events,
        config: &Arc<AcpConfig>,
        start: SessionStart,
        tools: ToolEndpoint,
        uninstructed: bool,
    ) {
        let reporter = connections
            .claim(start.session.clone(), events.clone())
            .keeping(&tools);
        let (sender, receiver) = mpsc::unbounded_channel();
        let route = Route {
            generation: reporter.generation,
            sender,
        };
        self.routes.insert(start.session.clone(), route);
        let request = start.request;
        let task = self.tasks.spawn(crate::protocol::v2::run_session(
            Arc::clone(config),
            start,
            receiver,
            reporter.clone(),
            Arc::clone(&self.permission_ids),
            tools,
            uninstructed,
        ));
        self.owners.insert(task.id(), Owner { request, reporter });
    }
}

/// An open the runtime holds until its backends are resolved.
struct Held {
    /// The backend whose adapter to start.
    backend: BackendId,
    /// The session to open.
    start: SessionStart,
    /// Where the session reaches its tools, and with which token.
    tools: ToolEndpoint,
}

/// The runtime's main loop: spawns a task per opened session, routes commands to it and
/// settles tasks as they end. Opens are held until `resolution` delivers the backends and
/// then run in the order they arrived; a sender dropped without a resolution resolves no
/// backend. The backends' instructions folders are prepared as soon as they are known, on a
/// blocking thread so a slow data folder holds up none of the runtime's other tasks, and a
/// session on a backend whose folder could not be prepared is opened to tell the user so.
/// Preparing a folder locks this process's run folder in it until the process exits, so the
/// folders of its connections survive any other Partitur preparing the folder; a session on a
/// backend whose folder could not be prepared writes no folder of its own.
/// [`Command::Reconfigure`] replaces the backends, and their folders, for every later open; it also ends the wait for a pending resolution,
/// which is then ignored. After [`Command::Shutdown`] (or once the backend is gone) it closes
/// every session and waits up to [`SHUTDOWN_GRACE`] for their tasks; no task runs before the
/// backends are resolved, so a shutdown before then ends the loop at once and drops the held
/// opens.
async fn run(
    mut commands: mpsc::UnboundedReceiver<Command>,
    mut resolution: oneshot::Receiver<Resolution>,
    events: Events,
    connections: Connections,
) {
    let mut backends: Option<Backends> = None;
    // The instructions folders that could not be prepared, known with the backends.
    let mut unwritten = HashSet::new();
    let mut held = VecDeque::new();
    let mut sessions = Sessions::default();
    // Set once shutdown began: the moment the remaining sessions are abandoned.
    let mut deadline: Option<Instant> = None;
    loop {
        if let Some(backends) = &backends {
            while let Some(Held {
                backend,
                start,
                tools,
            }) = held.pop_front()
            {
                match backends.get(&backend) {
                    Some(Ok(config)) => {
                        let uninstructed = config
                            .instructions_dir
                            .as_ref()
                            .is_some_and(|dir| unwritten.contains(dir));
                        sessions.spawn_session(
                            &connections,
                            &events,
                            config,
                            start,
                            tools,
                            uninstructed,
                        );
                    }
                    Some(Err(reason)) => emit(&events, unresolved(reason, start)),
                    None => emit(&events, not_configured(&backend, start)),
                }
            }
        }
        if deadline.is_some() && sessions.tasks.is_empty() {
            break;
        }
        tokio::select! {
            // The resolution is taken before any command, so backends known at start hold
            // no open and a shutdown queued right behind an open does not drop it.
            biased;
            Some(ended) = sessions.tasks.join_next_with_id() => {
                settle(ended, &mut sessions.owners, &mut sessions.routes);
            }
            resolved = &mut resolution, if backends.is_none() => {
                let resolved = resolved.unwrap_or_else(|_| {
                    tracing::error!("resolving the ACP backends failed, none is configured");
                    Resolution::new()
                });
                let (resolved, failed) = take_backends(resolved).await;
                unwritten = failed;
                backends = Some(resolved);
            }
            command = commands.recv(), if deadline.is_none() => match command {
                Some(Command::Open { backend, start, tools }) => {
                    held.push_back(Held { backend, start, tools });
                }
                Some(Command::Reconfigure(resolution)) => {
                    // Known backends end the wait for a pending resolution, which is ignored.
                    let (resolved, failed) = take_backends(resolution).await;
                    unwritten = failed;
                    backends = Some(resolved);
                }
                Some(Command::Session { session, command }) => {
                    route(&mut sessions.routes, &session, command);
                }
                Some(Command::Close { session }) => {
                    held.retain(|open: &Held| open.start.session != session);
                    close(&mut sessions.routes, &connections, &session);
                }
                Some(Command::Shutdown) | None => {
                    close_all(&mut sessions.routes);
                    deadline = Some(Instant::now() + SHUTDOWN_GRACE);
                }
            },
            () = sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => {
                tracing::warn!("ACP sessions did not close in time, killing their processes");
                break;
            }
        }
    }
}

/// Turns `resolution` into the backends the runtime keeps and prepares their instructions
/// folders, on a blocking thread so a slow data folder holds up none of the runtime's other
/// tasks. Returns the backends and the folders that could not be prepared.
async fn take_backends(resolution: Resolution) -> (Backends, HashSet<PathBuf>) {
    let backends: Backends = resolution
        .into_iter()
        .map(|(id, config)| (id, config.map(Arc::new)))
        .collect();
    let written = backends.clone();
    // Preparing cannot panic, so the blocking task always returns its folders.
    let unwritten = tokio::task::spawn_blocking(move || prepare_every_instructions(&written))
        .await
        .unwrap_or_default();
    (backends, unwritten)
}

/// The event failing `start`, whose backend could not be resolved for `reason`.
fn unresolved(reason: &SessionFailure, start: SessionStart) -> BackendEvent {
    BackendEvent::RequestFailed {
        request: start.request,
        session: start.session,
        error: reason.clone(),
    }
}

/// The event failing `start`, which named `backend`, a backend nobody configured.
fn not_configured(backend: &BackendId, start: SessionStart) -> BackendEvent {
    BackendEvent::RequestFailed {
        request: start.request,
        session: start.session,
        error: SessionFailure::Unresolved(format!("backend {backend} is not configured")),
    }
}

/// Cancels every session's turn and drops its route, which ends its command loop and closes
/// its adapter.
fn close_all(routes: &mut HashMap<SessionId, Route>) {
    for (_, route) in routes.drain() {
        // A session whose connection already ended has nothing to cancel.
        let _ = route.sender.send(SessionCommand::Cancel);
    }
}

/// Closes `session`'s current connection: forgets it first, so nothing the connection still
/// reports reaches the core, then cancels its turn and drops its route, which ends its command
/// loop and closes its adapter. A session without a connection is only forgotten.
///
/// [`AcpBackend::close_session`] forgot the connection the session had then. An open queued
/// before the close may have made its connection the current one since, so it is forgotten here.
fn close(routes: &mut HashMap<SessionId, Route>, connections: &Connections, session: &SessionId) {
    connections.forget(session);
    if let Some(route) = routes.remove(session) {
        // A session whose connection already ended has nothing to cancel.
        let _ = route.sender.send(SessionCommand::Cancel);
    }
}

/// Settles a session task that ended. A task that returned has already reported its end;
/// one that panicked or was aborted is logged, forgotten, and reported to the core like a
/// connection that broke: a closed session once it was reported, else a failed request. A
/// task whose connection was replaced reports nothing and leaves the newer one alone.
fn settle(
    ended: Result<(task::Id, ()), JoinError>,
    owners: &mut HashMap<task::Id, Owner>,
    routes: &mut HashMap<SessionId, Route>,
) {
    let (id, failure) = match ended {
        Ok((id, ())) => (id, None),
        Err(error) => (error.id(), Some(error)),
    };
    let Some(Owner { request, reporter }) = owners.remove(&id) else {
        return;
    };
    let Some(failure) = failure else { return };
    let session = reporter.session();
    tracing::error!(%session, error = %failure, "an ACP session task ended abnormally");
    if routes
        .get(session)
        .is_some_and(|route| route.generation == reporter.generation)
    {
        routes.remove(session);
    }
    let error = SessionFailure::Internal(format!("the session task failed: {failure}"));
    reporter.retire(|live| {
        let session = session.clone();
        Some(if live {
            BackendEvent::SessionClosed { session, error }
        } else {
            BackendEvent::RequestFailed {
                request,
                session,
                error,
            }
        })
    });
}

/// Hands `command` to `session`'s connection, forgetting sessions whose connection ended.
fn route(routes: &mut HashMap<SessionId, Route>, session: &SessionId, command: SessionCommand) {
    let Some(route) = routes.get(session) else {
        tracing::warn!(%session, "dropping a command for a session that was never opened");
        return;
    };
    if route.sender.send(command).is_err() {
        routes.remove(session);
        tracing::warn!(%session, "dropping a command for a session whose connection ended");
    }
}

#[cfg(test)]
mod tests;
