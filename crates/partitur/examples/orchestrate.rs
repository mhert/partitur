//! Runs one orchestration end to end against a real agent, the Claude Code adapter unless
//! another is named, without a window.
//!
//! The example builds a throwaway project in a temporary folder: two `git init`ed
//! repositories, `api` and `web`, each with an `AGENTS.md` saying `Reply briefly.`. Partitur's
//! state goes to a second temporary folder, so neither the user's projects nor their Partitur
//! data are touched. It then opens a project session (an orchestrator, since the project has
//! two repositories), lets it grant permission requests without asking, and prompts it to
//! propose one child per repository. The first pending proposal is approved as proposed, every
//! child granting permissions without asking. The run succeeds once the orchestrator has
//! received both children's results and ended the turn that followed.
//!
//! Every state transition is printed as one line, prefixed with the seconds since the start:
//! what the adapter reports (sessions created, tool calls, permission requests with the tool's
//! raw name, notices, turn ends, failures), every call of Partitur's own tools, what the
//! orchestrator's transcript gains (the proposal, the decision, each child result, Partitur's
//! notices) and every session's status change. The example exits with status 1 after 300
//! seconds without success, on a failed session or child, and when the orchestrator ends its
//! first turn without a proposal.
//!
//! ```text
//! CLAUDE_CONFIG_DIR=$HOME/.claude-main cargo run -p partitur --example orchestrate
//! PARTITUR_E2E_COMMAND=copilot PARTITUR_E2E_ARGS=--acp cargo run -p partitur --example orchestrate
//! PARTITUR_E2E_COMMAND=opencode PARTITUR_E2E_ARGS=acp cargo run -p partitur --example orchestrate
//! cargo build -p partitur && PARTITUR_E2E_SERVE=1 cargo run -p partitur --example orchestrate
//! ```
//!
//! With `PARTITUR_E2E_SERVE=1` the same run goes through a served machine: the example starts the
//! `partitur serve` built beside it, pairs with it, connects to it as the host `pc` and opens the
//! project there, so that every agent is a child of that program. The program's configuration and
//! data go to a third temporary folder. To pair, the example does what a user does: it runs
//! `partitur pair` on that folder, reads the code and proves with it who it is, under an identity
//! that is kept in its own throwaway data folder. The example's own configuration then names a
//! command that does not exist, so a session started on the wrong side fails instead of passing
//! unseen. A lost host fails the run with its reason. However the run ends, the program is asked to
//! end with SIGTERM, which ends its agents, and is waited for; only an example that is itself
//! killed leaves the program running, whose agents then end with the lost connection. Only on Linux
//! can the program be given folders of its own while its agents keep the user's login, so elsewhere
//! the example refuses the variable.
//!
//! Each session's system-prompt text is written to
//! `agent-instructions/sessions/<session>.<connection>/partitur.instructions.md` in the
//! throwaway data folder, one folder per connection, and the adapter is given that folder as
//! the app gives it its own, so an agent that reads it from a folder (GitHub Copilot CLI) gets
//! it here too. On a served machine that is the data folder of the host, below `serve`.
//!
//! Environment:
//! - `PARTITUR_E2E_COMMAND`: the adapter command line, split on whitespace (default
//!   `claude-agent-acp`; that default runs the pinned adapter package through `npx` when it is
//!   not on `PATH`).
//! - `PARTITUR_E2E_ARGS`: more arguments, split on whitespace and put after those of
//!   `PARTITUR_E2E_COMMAND`; none by default.
//! - `PARTITUR_E2E_SERVE`: `1` runs the agents on a served machine, as above. It needs a
//!   development build of the program (`cargo build -p partitur`), which running the example does
//!   not build. Any other value is an error.
//! - The adapter inherits the example's environment, so `CLAUDE_CONFIG_DIR` (or
//!   `COPILOT_HOME` for Copilot) selects the login it uses. On a served machine too: no login
//!   shell is asked, whose startup files could name another one.
//! - `RUST_LOG` filters the log written to stderr; the default is `warn`, and for the served
//!   program its own.

use std::collections::HashMap;
use std::env;
use std::error::Error;
use std::fmt::Display;
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, ExitCode, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use directories::BaseDirs;
use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use futures::executor::block_on;
use futures::future;
use futures::stream;
use partitur::{Composed, KnownHostsFile, Setup, compose};
use partitur_backend_acp::ADAPTER_COMMAND;
use partitur_core::{
    AgentUpdate, App, Approval, BackendEvent, BranchChoice, ChildChoice, ChildOutcome, Entry,
    FilesEvent, HostEvent, HostId, HostLinkId, HostLinks, HostTarget, Machine, MachinePath,
    ModuleEvent, OrchestratorTool, PartiturTool, PeerTool, ProjectId, Scope, SessionId,
    SessionNode, SessionTool, Status, StopReason, StoreEvent, ToolCall, ToolStatus, TypedCode,
};
use partitur_process::ProcessEnv;
use partitur_remote::PairError;
use partitur_store::StatePaths;
use tracing_subscriber::EnvFilter;

/// How long the whole run may take.
const DEADLINE: Duration = Duration::from_secs(300);

/// The orchestrator's first prompt.
const PROMPT: &str = "Use propose_children now to propose one child per repository; each child must create a file HELLO.md containing its repository's name and reply with one line. End your turn right after proposing.";

/// The repositories of the throwaway project.
const REPOSITORIES: [&str; 2] = ["api", "web"];

/// What every repository's `AGENTS.md` says.
const INSTRUCTIONS: &str = "Reply briefly.\n";

/// The backend every session runs on.
const BACKEND: &str = "claude";

/// The variable that puts the agents on a served machine.
const SERVE: &str = "PARTITUR_E2E_SERVE";

/// The name the served machine is given.
const HOST: &str = "pc";

/// The one backend of the example's own configuration when the agents belong on the served
/// machine: a command found nowhere, so no session can start on this side.
const NO_AGENT: &str = "partitur-e2e-runs-no-agent-here";

/// How long the served program may take to say where it listens, and to end once it is asked to.
const SERVE_LIMIT: Duration = Duration::from_secs(30);

/// How long the served program may take to know of a new code.
const LOOK_LIMIT: Duration = Duration::from_secs(5);

/// How long the loss of the host is waited for once a run on it has failed. What the loss ends is
/// reported right before it.
const LOSS_LIMIT: Duration = Duration::from_secs(1);

/// The longest text printed on one line; longer text is cut with an ellipsis.
const LINE_LIMIT: usize = 160;

type BoxError = Box<dyn Error>;

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .with_writer(io::stderr)
        .init();
    let started = Instant::now();
    match run(started) {
        Ok(()) => {
            say(started, "done");
            ExitCode::SUCCESS
        }
        Err(error) => {
            say(started, format!("failed: {error}"));
            ExitCode::FAILURE
        }
    }
}

/// Builds the project and runs the orchestration on it, on this side or through a served machine.
fn run(started: Instant) -> Result<(), BoxError> {
    let served = served()?;
    let project_dir = tempfile::tempdir()?;
    let data_dir = tempfile::tempdir()?;
    create_project(project_dir.path())?;
    say(
        started,
        format!(
            "project {} · data {}",
            project_dir.path().display(),
            data_dir.path().display()
        ),
    );
    let (command, args) = adapter_command()?;
    say(started, format!("adapter {command} {}", args.join(" ")));
    if !served {
        let config = config_text(&command, &args, toml::Table::new());
        let root = MachinePath::local(project_dir.path());
        say_instructions(started, &StatePaths::under(data_dir.path()));
        return orchestrate(
            started,
            project_dir.path(),
            &root,
            data_dir.path(),
            &config,
            None,
        );
    }
    // Outlives the program, which is ended below.
    let host_dir = tempfile::tempdir()?;
    let host = Host::start(host_dir.path(), &command, &args)?;
    say(
        started,
        format!(
            "host {HOST} · pid {} · listening on {}",
            host.program.id(),
            host.listens
        ),
    );
    let ran = host.offer().and_then(|offer| {
        let root = MachinePath::new(Machine::Host(HostId::try_from(HOST)?), project_dir.path());
        say_instructions(started, &StatePaths::under(&host.serves));
        let config = config_text(NO_AGENT, &[], toml::Table::new());
        orchestrate(
            started,
            project_dir.path(),
            &root,
            data_dir.path(),
            &config,
            Some(offer),
        )
    });
    let ended = host.end();
    match &ended {
        Ok(()) => say(started, format!("host {HOST} · ended")),
        Err(error) => say(started, format!("host {HOST} · {error}")),
    }
    ran.and(ended)
}

/// Whether the agents run on a served machine, as [`SERVE`] says.
fn served() -> Result<bool, BoxError> {
    match env::var_os(SERVE) {
        None => Ok(false),
        Some(value) if value == "1" => Ok(true),
        Some(value) => Err(format!("{SERVE} is `{}`, not `1`", value.display()).into()),
    }
}

/// Prints where `paths` has the sessions' system-prompt texts.
fn say_instructions(started: Instant, paths: &StatePaths) {
    say(
        started,
        format!("instructions {}", paths.instructions_dir().display()),
    );
}

/// Composes the app on the data folder `data` and the configuration `config`, opens `root`, which
/// is `project` on the machine the agents run on, and drives the orchestration to its end. That
/// machine is the one of `host`, which it is paired with first, or this side without one.
fn orchestrate(
    started: Instant,
    project: &Path,
    root: &MachinePath,
    data: &Path,
    config: &str,
    host: Option<Offer>,
) -> Result<(), BoxError> {
    // The adapter is configured as a user would configure it: a `config.toml` in the throwaway
    // data folder names the one backend, and the application is composed on it as the program
    // composes itself, without a window.
    let config_file = data.join("config.toml");
    fs::write(&config_file, config)?;
    let hosted = host.is_some();
    let Composed {
        mut app,
        backend_events: events,
        // Held until the run is over, since dropping it closes the connection.
        links,
        host_events,
        mut store_events,
        files_events,
        tool_calls,
        // Every child here works on the checked-out repository, so nothing queues git work,
        // and nothing searches or edits a setting: those receivers stay unread, and are kept
        // so their ports find them open.
        git_events: _git_events,
        search_events: _search_events,
        config_events: _config_events,
        project_settings_events: _project_settings_events,
        ..
    } = compose(Setup {
        config_file,
        data_dir: data.to_path_buf(),
        // The adapter inherits the example's environment, with nothing added.
        process_env: ProcessEnv::ready(Vec::new()),
        exe: None,
        known: Arc::new(KnownHostsFile::under(data)),
    })?;
    let received = forward(events, tool_calls, files_events, host_events);
    if let Some(offer) = host {
        pair(&*links, &received, offer)?;
        say(started, format!("host {HOST} · paired"));
    }
    let driven = drive(started, &mut app, &received, &mut store_events, root);
    if let Err(error) = driven {
        // What a lost host ends can be read before its loss, which alone has the reason.
        return Err(match hosted.then(|| loss(&received)).flatten() {
            Some(reason) => format!("{error} · {reason}").into(),
            None => error,
        });
    }
    for repository in REPOSITORIES {
        let hello = project.join(repository).join("HELLO.md");
        match fs::read_to_string(&hello) {
            Ok(content) => say(
                started,
                format!("{repository}/HELLO.md · {}", one_line(&content)),
            ),
            Err(error) => say(started, format!("{repository}/HELLO.md · {error}")),
        }
    }
    Ok(())
}

/// Prompts an orchestrator of the project at `root` and feeds `app` what is `received` until the
/// run is complete.
fn drive(
    started: Instant,
    app: &mut App,
    received: &mpsc::Receiver<Incoming>,
    store_events: &mut UnboundedReceiver<StoreEvent>,
    root: &MachinePath,
) -> Result<(), BoxError> {
    // As the window does at its start; the data folder is new, so no child waits yet.
    app.report_waiting_at_start()?;

    let project = opened(started, app, received, root)?;
    let orchestrator = app.new_session(project, Scope::Project)?;
    // An orchestrator asks before reading or searching too; granting those without asking
    // keeps the run from waiting on a user who is not there. Changing calls stay denied.
    app.set_auto_allow(orchestrator.clone(), true)?;
    app.submit_prompt(PROMPT)?;
    say(started, "prompted the orchestrator");

    let mut run = Run::new(started, orchestrator);
    run.observe(app)?;
    loop {
        take(app, &mut run, next(started, received)?)?;
        // A write the store failed stops the run.
        while let Ok(event) = store_events.try_recv() {
            app.apply_store_event(event)?;
        }
        if run.observe(app)? {
            return Ok(());
        }
    }
}

/// What is `received` next, waited for until the run's deadline.
fn next(started: Instant, received: &mpsc::Receiver<Incoming>) -> Result<Incoming, BoxError> {
    let remaining = DEADLINE
        .checked_sub(started.elapsed())
        .ok_or("the deadline passed")?;
    received
        .recv_timeout(remaining)
        .map_err(|error| match error {
            RecvTimeoutError::Timeout => "the deadline passed".into(),
            RecvTimeoutError::Disconnected => "the backend stopped".into(),
        })
}

/// Opens `root` as a project, once its host is connected when it is on one. The folder is scanned
/// and has its settings read in the background; the answers are waited for.
fn opened(
    started: Instant,
    app: &mut App,
    received: &mpsc::Receiver<Incoming>,
    root: &MachinePath,
) -> Result<ProjectId, BoxError> {
    if *root.machine() == Machine::Local {
        app.open_project(root);
    }
    loop {
        match next(started, received)? {
            Incoming::Files(event) => {
                if let Some(project) = app.apply_files_event(event)? {
                    return Ok(project);
                }
            }
            Incoming::Host(event) => {
                take_host(app, event)?;
                say(started, format!("host {HOST} · connected"));
                app.open_project(root);
            }
            // No session is open yet, so neither has anything to say of the run.
            Incoming::Event(event) => app.apply_event(event)?,
            Incoming::Tool(call) => app.call_tool(call)?,
        }
    }
}

/// Hands `app` what is heard of the host.
///
/// # Errors
///
/// Returns why the host is lost, when it is.
fn take_host(app: &mut App, event: HostEvent) -> Result<(), BoxError> {
    let lost = match &event {
        HostEvent::Lost { reason, .. } => Some(reason.clone()),
        HostEvent::Connected { .. }
        | HostEvent::Paired { .. }
        | HostEvent::PairingFailed { .. } => None,
    };
    app.apply_host_event(event);
    lost.map_or(Ok(()), |reason| Err(reason.into()))
}

/// Pairs with the host that made `offer`, as `links` does for the user, and connects to it. What is
/// heard of the host is `received`.
///
/// # Errors
///
/// Fails when the two are not paired.
fn pair(
    links: &dyn HostLinks,
    received: &mpsc::Receiver<Incoming>,
    offer: Offer,
) -> Result<(), BoxError> {
    let Offer { to, code } = offer;
    let deadline = Instant::now() + LOOK_LIMIT;
    loop {
        links.pair(to.clone(), code.clone());
        // It ends by itself in half a minute.
        match received.recv()? {
            Incoming::Host(HostEvent::Paired { .. }) => break,
            // The program looks for a new code every second, and nobody types one faster.
            Incoming::Host(HostEvent::PairingFailed { reason, .. })
                if reason == PairError::NoCode.to_string() && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(200));
            }
            Incoming::Host(HostEvent::PairingFailed { reason, .. }) => return Err(reason.into()),
            _ => return Err("something else happened before the host was paired".into()),
        }
    }
    links.connect(HostLinkId(1), to);
    Ok(())
}

/// Why the host is lost, when that is `received` within [`LOSS_LIMIT`]. Everything received before
/// it is dropped: the run has failed.
fn loss(received: &mpsc::Receiver<Incoming>) -> Option<String> {
    let deadline = Instant::now() + LOSS_LIMIT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match received.recv_timeout(remaining) {
            Ok(Incoming::Host(HostEvent::Lost { reason, .. })) => return Some(reason),
            Ok(_) if !remaining.is_zero() => {}
            _ => return None,
        }
    }
}

/// What the user carries from the host to this side.
struct Offer {
    /// The host and where it listens.
    to: HostTarget,
    code: TypedCode,
}

/// A running `partitur serve` on folders of its own. Dropping it ends it.
struct Host {
    program: Child,
    /// Where it says it listens.
    listens: String,
    /// The folder that all of its folders are in.
    folder: PathBuf,
    /// The one of them it keeps its own files in.
    serves: PathBuf,
}

impl Host {
    /// Starts the program with its configuration and data below `folder`, its one backend running
    /// `command` with `args`, and waits until it listens.
    ///
    /// # Errors
    ///
    /// Fails where the program cannot be kept off the user's folders, when it was not built and
    /// when it does not listen in time.
    fn start(folder: &Path, command: &str, args: &[String]) -> Result<Self, BoxError> {
        if !cfg!(target_os = "linux") {
            return Err(format!(
                "{SERVE} works on Linux only: elsewhere `partitur serve` would use the user's own \
                 configuration and data"
            )
            .into());
        }
        // A relative folder in these variables is ignored, and the user's would be used.
        let folder = fs::canonicalize(folder)?;
        let config_dir = config_home(&folder).join("partitur");
        fs::create_dir_all(&config_dir)?;
        fs::write(
            config_dir.join("config.toml"),
            config_text(command, args, own_env()?),
        )?;
        let program = program_on(&folder)?
            .args(["serve", "--listen", "127.0.0.1:0"])
            .spawn()?;
        let serves = data_home(&folder).join("partitur").join("serve");
        let mut host = Self {
            program,
            listens: String::new(),
            folder,
            serves,
        };
        let stdout = host
            .program
            .stdout
            .take()
            .ok_or("partitur serve has no standard output")?;
        host.listens = announced(stdout)?;
        Ok(host)
    }

    /// Has the program offer a code, as the user does who sits there.
    ///
    /// # Errors
    ///
    /// Fails when the program offers none.
    fn offer(&self) -> Result<Offer, BoxError> {
        const SAYS: &str = "Pairing code: ";
        let said = program_on(&self.folder)?.arg("pair").output()?;
        if !said.status.success() {
            return Err(format!("partitur pair ended with {}", said.status).into());
        }
        let said = String::from_utf8(said.stdout)?;
        let code = said.lines().find_map(|line| line.strip_prefix(SAYS));
        // What it said instead may hold the code, so it is not printed.
        let code = code.ok_or("partitur pair showed no code")?;
        Ok(Offer {
            to: HostTarget {
                host: HostId::try_from(HOST)?,
                address: self.listens.parse()?,
            },
            code: TypedCode::new(code),
        })
    }

    /// Ends the program and its agents.
    ///
    /// # Errors
    ///
    /// Fails when the program does not end in time or not with success.
    fn end(mut self) -> Result<(), BoxError> {
        let status = self.stop()?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("partitur serve ended with {status}").into())
        }
    }

    /// Asks the program to end, unless it has already, and waits for it. One that does not end in
    /// time is killed.
    fn stop(&mut self) -> Result<ExitStatus, BoxError> {
        if let Some(status) = self.program.try_wait()? {
            return Ok(status);
        }
        let asked = Command::new("kill")
            .args(["-TERM", &self.program.id().to_string()])
            .status();
        let deadline = Instant::now() + SERVE_LIMIT;
        while matches!(&asked, Ok(sent) if sent.success()) && Instant::now() < deadline {
            if let Some(status) = self.program.try_wait()? {
                return Ok(status);
            }
            thread::sleep(Duration::from_millis(20));
        }
        self.program.kill()?;
        self.program.wait()?;
        Err(
            "partitur serve did not end when asked to and was killed; look for agents it left"
                .into(),
        )
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        // Has nothing left to do after `end`.
        if let Err(error) = self.stop() {
            eprintln!("{error}");
        }
    }
}

/// The program, to be run with its configuration and data below `folder`. Its standard output is
/// for the example.
fn program_on(folder: &Path) -> Result<Command, BoxError> {
    let mut command = Command::new(program()?);
    command
        .env("XDG_CONFIG_HOME", config_home(folder))
        .env("XDG_DATA_HOME", data_home(folder))
        // Without a terminal `serve` asks the login shell for the environment, whose startup files
        // could name another login than the example was started with. A shell that cannot be
        // started leaves the inherited environment.
        .env("SHELL", folder.join("no-shell"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    Ok(command)
}

/// Where the program finds its configuration below `folder`.
fn config_home(folder: &Path) -> PathBuf {
    folder.join("config")
}

/// Where the program keeps its data below `folder`.
fn data_home(folder: &Path) -> PathBuf {
    folder.join("data")
}

/// The `partitur` built beside this example.
fn program() -> Result<PathBuf, BoxError> {
    let example = env::current_exe()?;
    let program = example
        .parent()
        .and_then(Path::parent)
        .ok_or("the example is in no build folder")?
        .join("partitur");
    if !program.is_file() {
        return Err(format!(
            "there is no {}: run `cargo build -p partitur` first",
            program.display()
        )
        .into());
    }
    Ok(program)
}

/// The variables [`program_on`] changes for the program, as the example has them, or as they are
/// taken to be without them. The backend sets them back for its agents, which keep settings and
/// logins in these folders.
fn own_env() -> Result<toml::Table, BoxError> {
    let dirs = BaseDirs::new().ok_or("there is no home folder")?;
    let shell = env::var_os("SHELL").map_or_else(|| "/bin/sh".into(), PathBuf::from);
    let mut own = toml::Table::new();
    for (name, path) in [
        ("SHELL", shell.as_path()),
        ("XDG_CONFIG_HOME", dirs.config_dir()),
        ("XDG_DATA_HOME", dirs.data_dir()),
    ] {
        let value = path
            .to_str()
            .ok_or_else(|| format!("{name} is not UTF-8"))?;
        own.insert(name.into(), value.into());
    }
    Ok(own)
}

/// Where the program writing `stdout` says that it listens.
fn announced(stdout: ChildStdout) -> Result<String, BoxError> {
    const SAYS: &str = "listening on ";
    let (sender, first) = mpsc::channel();
    thread::spawn(move || {
        // Nobody waits for it any more when it comes too late.
        let _ = BufReader::new(stdout)
            .lines()
            .next()
            .map(|line| sender.send(line));
    });
    let line = first.recv_timeout(SERVE_LIMIT).map_err(|error| match error {
        RecvTimeoutError::Timeout => "partitur serve did not say in time where it listens",
        RecvTimeoutError::Disconnected => {
            "partitur serve ended before it said where it listens; only a development build offers it"
        }
    })??;
    line.strip_prefix(SAYS)
        .map(str::to_owned)
        .ok_or_else(|| format!("partitur serve said `{line}`, not `{SAYS}…`").into())
}

/// Creates the repositories of the throwaway project under `root`.
fn create_project(root: &Path) -> Result<(), BoxError> {
    for repository in REPOSITORIES {
        let path = root.join(repository);
        fs::create_dir_all(&path)?;
        let status = Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&path)
            .status()?;
        if !status.success() {
            return Err(format!("git init failed in {}", path.display()).into());
        }
        fs::write(path.join("AGENTS.md"), INSTRUCTIONS)?;
    }
    Ok(())
}

/// The adapter's command line: `PARTITUR_E2E_COMMAND` split on whitespace and followed by
/// `PARTITUR_E2E_ARGS` split the same way. The default adapter without arguments runs the
/// pinned adapter package through `npx` when it is not on `PATH`, as it does for any backend
/// configured with it.
fn adapter_command() -> Result<(String, Vec<String>), BoxError> {
    let line = env::var("PARTITUR_E2E_COMMAND").unwrap_or_else(|_| ADAPTER_COMMAND.to_owned());
    let extra = env::var("PARTITUR_E2E_ARGS").unwrap_or_default();
    let mut words = line.split_whitespace();
    let program = words.next().ok_or("PARTITUR_E2E_COMMAND is empty")?;
    let args = words
        .chain(extra.split_whitespace())
        .map(str::to_owned)
        .collect();
    Ok((program.to_owned(), args))
}

/// The text of a `config.toml` whose one backend, [`BACKEND`], runs `command` with `args` and the
/// variables `env` added to its environment.
fn config_text(command: &str, args: &[String], env: toml::Table) -> String {
    let mut backend = toml::Table::new();
    backend.insert("command".into(), command.into());
    backend.insert("args".into(), args.to_vec().into());
    if !env.is_empty() {
        backend.insert("env".into(), env.into());
    }
    let mut backends = toml::Table::new();
    backends.insert(BACKEND.into(), backend.into());
    let mut config = toml::Table::new();
    config.insert("backends".into(), backends.into());
    config.to_string()
}

/// What reaches the main loop: an event of the backend, a call of Partitur's tools, an answer of
/// the files port, such as the read of the files a first prompt waits for, or what is heard of
/// the host.
enum Incoming {
    Event(BackendEvent),
    Tool(ToolCall),
    Files(FilesEvent),
    Host(HostEvent),
}

/// Hands `incoming` to `app`, reporting a backend event or a tool call in `run` first.
fn take(app: &mut App, run: &mut Run, incoming: Incoming) -> Result<(), BoxError> {
    match incoming {
        Incoming::Event(event) => {
            run.report_event(app, &event);
            app.apply_event(event)?;
        }
        Incoming::Tool(call) => {
            run.report_tool(&call.session, &call.tool);
            app.call_tool(call)?;
        }
        Incoming::Files(event) => {
            app.apply_files_event(event)?;
        }
        Incoming::Host(event) => take_host(app, event)?,
    }
    Ok(())
}

/// Moves the backend's events, the tool server's calls, the files port's answers and what is heard
/// of the hosts, as they arrive, to a channel the main loop can wait on with a timeout.
fn forward(
    events: UnboundedReceiver<BackendEvent>,
    tool_calls: UnboundedReceiver<ToolCall>,
    files: UnboundedReceiver<FilesEvent>,
    hosts: UnboundedReceiver<HostEvent>,
) -> mpsc::Receiver<Incoming> {
    let (sender, received) = mpsc::channel();
    // The events stream ends the merged one: its end is marked by a `None`, so the loop stops
    // (and the channel disconnects) once the backend and its tool server, which both send on
    // it, have stopped.
    let events = events
        .map(|event| Some(Incoming::Event(event)))
        .chain(stream::once(future::ready(None)));
    let tool_calls = tool_calls.map(|call| Some(Incoming::Tool(call)));
    let files = files.map(|event| Some(Incoming::Files(event)));
    let hosts = hosts.map(|event| Some(Incoming::Host(event)));
    let mut merged = stream::select(
        events,
        stream::select(tool_calls, stream::select(files, hosts)),
    );
    thread::spawn(move || {
        while let Some(Some(incoming)) = block_on(merged.next()) {
            if sender.send(incoming).is_err() {
                break;
            }
        }
    });
    received
}

/// What the run has seen so far.
struct Run {
    started: Instant,
    orchestrator: SessionId,
    /// How many of the orchestrator's transcript entries were looked at.
    seen: usize,
    /// Every session's last printed status.
    statuses: HashMap<SessionId, Status>,
    /// Each session's name in the printed lines.
    labels: HashMap<SessionId, String>,
    /// Whether the orchestrator proposed anything yet.
    proposed: bool,
}

impl Run {
    fn new(started: Instant, orchestrator: SessionId) -> Self {
        let labels = HashMap::from([(orchestrator.clone(), "orchestrator".to_owned())]);
        Self {
            started,
            orchestrator,
            seen: 0,
            statuses: HashMap::new(),
            labels,
            proposed: false,
        }
    }

    /// The name of `session` in the printed lines.
    fn label(&self, session: &SessionId) -> String {
        self.labels
            .get(session)
            .cloned()
            .unwrap_or_else(|| session.to_string())
    }

    /// Prints what the adapter reported in `event`, when it is a state transition; text
    /// chunks, usage and configuration are left out.
    fn report_event(&self, app: &App, event: &BackendEvent) {
        let text = match event {
            BackendEvent::SessionCreated { session, .. } => {
                format!("session created · {}", self.label(session))
            }
            BackendEvent::SessionLoaded { session, .. } => {
                format!("session loaded · {}", self.label(session))
            }
            BackendEvent::SessionClosed { session, error } => {
                format!("session closed · {} · {error}", self.label(session))
            }
            BackendEvent::RequestFailed { session, error, .. } => {
                format!("request failed · {} · {error}", self.label(session))
            }
            BackendEvent::ToolReported { session, tool } => self.describe_tool(session, tool),
            BackendEvent::Update { session, update } => {
                let Some(text) = describe_update(update) else {
                    return;
                };
                format!("{} · {text}", self.label(session))
            }
        };
        say(self.started, text);
        if let BackendEvent::Update {
            update: AgentUpdate::TurnEnded(_),
            session,
        } = event
            && session == &self.orchestrator
            && let Some(Entry::Agent(text)) = app.session_view().and_then(|view| {
                view.entries
                    .iter()
                    .rev()
                    .find(|entry| matches!(entry, Entry::Agent(_)))
                    .cloned()
            })
        {
            say(
                self.started,
                format!("orchestrator said · {}", one_line(&text)),
            );
        }
    }

    /// Prints the call of `tool` by `session`.
    fn report_tool(&self, session: &SessionId, tool: &PartiturTool) {
        say(self.started, self.describe_tool(session, tool));
    }

    /// One line for the call of `tool` by `session`.
    fn describe_tool(&self, session: &SessionId, tool: &PartiturTool) -> String {
        let tool = match tool {
            PartiturTool::Workflow(ModuleEvent::SuperpowersV7(event)) => {
                event.tool_name().to_owned()
            }
            PartiturTool::Workflow(ModuleEvent::BmadV6_12(event)) => event.tool_name().to_owned(),
            PartiturTool::Orchestrator(tool) => self.describe_orchestrator_tool(tool),
            PartiturTool::AskUser(question) => {
                format!("ask_user · {} options", question.options.len())
            }
            PartiturTool::Show(drawing) => drawing.kind.tool().to_owned(),
            PartiturTool::ShowImage { path } => format!("show_image · {}", path.display()),
            PartiturTool::RequestReview { .. } => "request_review".to_owned(),
            PartiturTool::ReportWorkspace { branch, .. } => format!("report_workspace · {branch}"),
            PartiturTool::Session(SessionTool::Rename { title, session }) => match session {
                Some(child) => format!("rename_session · {} · {title}", self.label(child)),
                None => format!("rename_session · {title}"),
            },
            PartiturTool::Session(SessionTool::ProposeTitle { title }) => {
                format!("propose_title · {title}")
            }
            PartiturTool::Peers(PeerTool::ProposeSession { title, .. }) => {
                format!("propose_session · {title}")
            }
            PartiturTool::Peers(PeerTool::ListSessions) => "list_sessions".to_owned(),
            PartiturTool::Peers(PeerTool::ReadSession { session, .. }) => {
                format!("read_session · {}", self.label(session))
            }
        };
        format!("tool called · {} · {tool}", self.label(session))
    }

    /// The tool and its arguments in a few words.
    fn describe_orchestrator_tool(&self, tool: &OrchestratorTool) -> String {
        match tool {
            OrchestratorTool::ProposeChildren(children) => {
                format!("propose_children · {} children", children.len())
            }
            OrchestratorTool::ConfigureChildren(children) => {
                format!("configure_children · {} children", children.len())
            }
            OrchestratorTool::ListChildren => "list_children".to_owned(),
            OrchestratorTool::CancelChild { child } => {
                format!("cancel_child · {}", self.label(child))
            }
            OrchestratorTool::GetChildResult { child } => {
                format!("get_child_result · {}", self.label(child))
            }
            OrchestratorTool::SendToChild { child, prompt, .. } => format!(
                "send_to_child · {} · {}",
                self.label(child),
                one_line(prompt)
            ),
        }
    }

    /// Prints the status changes and the orchestrator's new transcript entries, approves its
    /// first pending proposal, and tells whether the run is complete.
    ///
    /// # Errors
    ///
    /// Fails when the orchestrator or a child failed, when the orchestrator ended its first
    /// turn without a proposal, or when the approval is refused.
    fn observe(&mut self, app: &mut App) -> Result<bool, BoxError> {
        self.report_statuses(app);
        let (fresh, results, ended) = {
            let Some(view) = app.session_view() else {
                return Err("the orchestrator is not selected".into());
            };
            let fresh: Vec<Entry> = view.entries.iter().skip(self.seen).cloned().collect();
            self.seen = view.entries.len();
            let results = view
                .entries
                .iter()
                .filter(|entry| matches!(entry, Entry::ChildResult { .. }))
                .count();
            let ended = matches!(view.entries.last(), Some(Entry::TurnEnded(_)));
            (fresh, results, ended)
        };
        let mut approve = None;
        for entry in fresh {
            match entry {
                Entry::Proposal {
                    id,
                    children,
                    decision: None,
                } => {
                    self.proposed = true;
                    say(
                        self.started,
                        format!("proposal: {} children", children.len()),
                    );
                    for child in &children {
                        say(
                            self.started,
                            format!(
                                "  {} · {} · {}",
                                child.repository,
                                child.title,
                                one_line(&child.prompt)
                            ),
                        );
                    }
                    approve.get_or_insert((id, children));
                }
                Entry::ChildResult {
                    repository,
                    title,
                    outcome,
                    text,
                    ..
                } => {
                    say(
                        self.started,
                        format!(
                            "child result · {repository} · {title} · {} · {}",
                            describe_outcome(&outcome),
                            one_line(&text)
                        ),
                    );
                    if let ChildOutcome::Failed(error) = outcome {
                        return Err(format!("the child in {repository} failed: {error}").into());
                    }
                }
                Entry::Notice(text) => say(self.started, format!("notice · {}", one_line(&text))),
                Entry::PartiturPrompt(text) => {
                    say(self.started, format!("woken · {}", one_line(&text)));
                }
                Entry::Failed(error) => {
                    return Err(format!("the orchestrator failed: {error}").into());
                }
                Entry::TurnEnded(_) if !self.proposed => {
                    return Err("the orchestrator ended its turn without a proposal".into());
                }
                _ => {}
            }
        }
        if let Some((proposal, children)) = approve {
            let choices = card(app, &self.orchestrator, children)?;
            let approval = app.approve_proposal(self.orchestrator.clone(), proposal, choices)?;
            let Approval::Started(started) = approval else {
                return Err("checked-out children should start at once".into());
            };
            say(
                self.started,
                format!("approved: {} children started", started.len()),
            );
            self.report_statuses(app);
            return Ok(false);
        }
        Ok(results >= REPOSITORIES.len() && ended)
    }

    /// Prints every session whose status changed since the last call, learning the names of
    /// sessions it has not seen before from the tree.
    fn report_statuses(&mut self, app: &App) {
        let mut nodes = Vec::new();
        for project in app.tree().projects {
            collect(project.sessions, &mut nodes);
        }
        for node in nodes {
            self.labels.entry(node.id.clone()).or_insert_with(|| {
                if node.scope_label.is_empty() {
                    node.title.clone()
                } else {
                    node.scope_label.clone()
                }
            });
            if self.statuses.get(&node.id) != Some(&node.status) {
                say(
                    self.started,
                    format!("status · {} · {:?}", self.label(&node.id), node.status),
                );
                self.statuses.insert(node.id, node.status);
            }
        }
    }
}

/// Flattens `sessions` and their children into `out`.
fn collect(sessions: Vec<SessionNode>, out: &mut Vec<SessionNode>) {
    for mut session in sessions {
        let children = std::mem::take(&mut session.children);
        out.push(session);
        collect(children, out);
    }
}

/// One line for an update the adapter sent, or `None` when it is not a state transition.
fn describe_update(update: &AgentUpdate) -> Option<String> {
    Some(match update {
        AgentUpdate::ToolCall {
            title,
            kind,
            status,
            ..
        } => format!("tool call · {kind:?} · {status:?} · {}", one_line(title)),
        AgentUpdate::ToolCallUpdate {
            id,
            status: Some(status @ (ToolStatus::Completed | ToolStatus::Failed)),
            ..
        } => format!("tool call {id} · {status:?}"),
        AgentUpdate::PermissionRequested {
            title,
            kind,
            options,
            name,
            ..
        } => {
            let options: Vec<String> = options
                .iter()
                .map(|option| format!("{}={:?}", option.id, option.kind))
                .collect();
            format!(
                "permission requested · {kind:?} · name {} · {} · options {}",
                name.as_deref().unwrap_or("(none)"),
                one_line(title),
                options.join(",")
            )
        }
        AgentUpdate::Notice(text) => format!("notice · {}", one_line(text)),
        AgentUpdate::TurnEnded(reason) => format!("turn ended · {reason:?}"),
        AgentUpdate::Failed(error) => format!("failed · {}", one_line(error)),
        _ => return None,
    })
}

/// One word or phrase for how a child's turn ended.
fn describe_outcome(outcome: &ChildOutcome) -> String {
    match outcome {
        ChildOutcome::Ended(StopReason::EndTurn) => "ended".to_owned(),
        ChildOutcome::Ended(reason) => format!("ended {reason:?}"),
        ChildOutcome::Failed(error) => format!("failed {}", one_line(error)),
    }
}

/// `text` on one line: whitespace runs collapsed to one space, cut at [`LINE_LIMIT`]
/// characters.
fn one_line(text: &str) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.chars().count() <= LINE_LIMIT {
        return joined;
    }
    let mut cut: String = joined.chars().take(LINE_LIMIT).collect();
    cut.push('…');
    cut
}

/// Prints `text` with the seconds since `started`.
fn say(started: Instant, text: impl Display) {
    println!("[{:6.1}s] {text}", started.elapsed().as_secs_f64());
}

/// The card's choices for the proposed `children` of `orchestrator`: each as proposed, granting
/// permissions without asking, unreviewed, as it is in its repository, on the backend, model
/// and effort the card starts it with.
fn card(
    app: &App,
    orchestrator: &SessionId,
    children: Vec<partitur_core::ProposedChild>,
) -> Result<Vec<ChildChoice>, BoxError> {
    let mut choices = Vec::new();
    for child in children {
        let start = app.proposal_start(orchestrator, &child)?;
        choices.push(ChildChoice {
            repository: child.repository,
            prompt: child.prompt,
            title: child.title,
            auto_allow: true,
            review: partitur_core::ReviewMode::None,
            branch: BranchChoice::default(),
            backend: start.backend,
            model: start.model,
            effort: start.effort,
            suggested: child.suggested,
            picked: partitur_core::Picked::default(),
        });
    }
    Ok(choices)
}
