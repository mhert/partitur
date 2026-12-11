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
//! ```
//!
//! Each session's system-prompt text is written to
//! `agent-instructions/sessions/<session>.<connection>/partitur.instructions.md` in the
//! throwaway data folder, one folder per connection, and the adapter is given that folder as
//! the app gives it its own, so an agent that reads it from a folder (GitHub Copilot CLI) gets
//! it here too.
//!
//! Environment:
//! - `PARTITUR_E2E_COMMAND`: the adapter command line, split on whitespace (default
//!   `claude-agent-acp`; that default runs the pinned adapter package through `npx` when it is
//!   not on `PATH`).
//! - `PARTITUR_E2E_ARGS`: more arguments, split on whitespace and put after those of
//!   `PARTITUR_E2E_COMMAND`; none by default.
//! - The adapter inherits the example's environment, so `CLAUDE_CONFIG_DIR` (or
//!   `COPILOT_HOME` for Copilot) selects the login it uses.
//! - `RUST_LOG` filters the log written to stderr; the default is `warn`.

use std::collections::HashMap;
use std::env;
use std::error::Error;
use std::fmt::Display;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use futures::executor::block_on;
use futures::future;
use futures::stream;
use partitur_backend_acp::{
    ADAPTER_COMMAND, AcpBackend, AcpConfig, AgentKind, prepare_instructions,
};
use partitur_core::{
    AgentUpdate, App, Approval, BackendEvent, BackendId, BackendInfo, BranchChoice, ChildChoice,
    ChildOutcome, Entry, FilesEvent, GlobalSettings, ModuleEvent, OrchestratorTool, PartiturTool,
    PeerTool, ProjectId, Scope, SessionId, SessionNode, SessionTool, Status, StopReason, ToolCall,
    ToolStatus,
};
use partitur_git::GitCli;
use partitur_mcp::ToolServer;
use partitur_store::{DiskFiles, FileStore, FileWriter, StatePaths};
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

/// Opens `folder` as a project, which is scanned and has its settings read in the background,
/// and waits for `events` to bring the answers.
fn opened(
    app: &mut App,
    events: &mut UnboundedReceiver<FilesEvent>,
    folder: &Path,
) -> Result<ProjectId, BoxError> {
    app.open_project(folder);
    loop {
        let event = block_on(events.next()).ok_or("the files port stopped")?;
        if let Some(project) = app.apply_files_event(event)? {
            return Ok(project);
        }
    }
}

/// Builds the project and the app, prompts the orchestrator and drives it to the end.
fn run(started: Instant) -> Result<(), BoxError> {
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

    let backend_id = BackendId::try_from(BACKEND)?;
    // The folder the app uses under its data folder; prepared here so the line below can name
    // it, and prepared again by the backend, which finds nothing to clear.
    let instructions_dir = data_dir.path().join("agent-instructions");
    prepare_instructions(&instructions_dir)?;
    say(
        started,
        format!("instructions {}", instructions_dir.display()),
    );
    let config = AcpConfig {
        instructions_dir: Some(instructions_dir),
        ..adapter_config()?
    };
    say(
        started,
        format!(
            "adapter {} {}",
            config.command.display(),
            config.args.join(" ")
        ),
    );
    let info = BackendInfo {
        id: backend_id.clone(),
        name: BACKEND.to_owned(),
        command: config.command.display().to_string(),
    };
    let (tool_server, tool_calls) = ToolServer::start()?;
    let endpoints = tool_server.endpoints();
    let (backend, events) = AcpBackend::start(
        HashMap::from([(backend_id.clone(), config)]),
        endpoints,
        tool_server,
    )?;
    let paths = StatePaths::under(data_dir.path());
    let (writer, mut store_events) = FileWriter::start(FileStore::new(paths.clone()))?;
    // Every child here works on the checked-out repository, so nothing queues git work and
    // the receiver stays unread.
    let (git, _git_events) = GitCli::start();
    let (files, mut files_events) = DiskFiles::start(FileStore::new(paths));
    let mut app = App::load(
        Box::new(backend),
        Box::new(writer.store()),
        Box::new(writer),
        Box::new(git),
        Box::new(files),
        vec![info],
        backend_id,
        GlobalSettings::default(),
        Box::new(partitur_core::SystemClock),
    )?;
    // As the window does at its start; the data folder is new, so no child waits yet.
    app.report_waiting_at_start()?;

    let project = opened(&mut app, &mut files_events, project_dir.path())?;
    let orchestrator = app.new_session(project, Scope::Project)?;
    // An orchestrator asks before reading or searching too; granting those without asking
    // keeps the run from waiting on a user who is not there. Changing calls stay denied.
    app.set_auto_allow(orchestrator.clone(), true)?;
    app.submit_prompt(PROMPT)?;
    say(started, "prompted the orchestrator");

    let mut run = Run::new(started, orchestrator);
    run.observe(&mut app)?;
    let received = forward(events, tool_calls, files_events);
    loop {
        let remaining = DEADLINE
            .checked_sub(started.elapsed())
            .ok_or("the deadline passed")?;
        let incoming = match received.recv_timeout(remaining) {
            Ok(incoming) => incoming,
            Err(RecvTimeoutError::Timeout) => return Err("the deadline passed".into()),
            Err(RecvTimeoutError::Disconnected) => return Err("the backend stopped".into()),
        };
        take(&mut app, &mut run, incoming)?;
        // A write the store failed stops the run.
        while let Ok(event) = store_events.try_recv() {
            app.apply_store_event(event)?;
        }
        if run.observe(&mut app)? {
            break;
        }
    }
    for repository in REPOSITORIES {
        let hello = project_dir.path().join(repository).join("HELLO.md");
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

/// How to start the adapter: `PARTITUR_E2E_COMMAND` split on whitespace and followed by
/// `PARTITUR_E2E_ARGS` split the same way, or the pinned adapter package through `npx` when the
/// command is the default adapter without arguments and not on `PATH`.
fn adapter_config() -> Result<AcpConfig, BoxError> {
    let line = env::var("PARTITUR_E2E_COMMAND").unwrap_or_else(|_| ADAPTER_COMMAND.to_owned());
    let extra = env::var("PARTITUR_E2E_ARGS").unwrap_or_default();
    let mut words = line.split_whitespace();
    let program = words.next().ok_or("PARTITUR_E2E_COMMAND is empty")?;
    let args: Vec<String> = words
        .chain(extra.split_whitespace())
        .map(str::to_owned)
        .collect();
    if program == ADAPTER_COMMAND && args.is_empty() && !on_path(program) {
        return Ok(AcpConfig::default());
    }
    Ok(AcpConfig {
        agent: AgentKind::of_command(Path::new(program)),
        command: PathBuf::from(program),
        args,
        ..AcpConfig::default()
    })
}

/// Whether `program` is a file in one of the folders of `PATH`.
fn on_path(program: &str) -> bool {
    env::var_os("PATH")
        .is_some_and(|path| env::split_paths(&path).any(|folder| folder.join(program).is_file()))
}

/// What reaches the main loop: an event of the backend, a call of Partitur's tools or an
/// answer of the files port, such as the read of the files a first prompt waits for.
enum Incoming {
    Event(BackendEvent),
    Tool(ToolCall),
    Files(FilesEvent),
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
    }
    Ok(())
}

/// Moves the backend's events, the tool server's calls and the files port's answers, as they
/// arrive, to a channel the main loop can wait on with a timeout.
fn forward(
    events: UnboundedReceiver<BackendEvent>,
    tool_calls: UnboundedReceiver<ToolCall>,
    files: UnboundedReceiver<FilesEvent>,
) -> mpsc::Receiver<Incoming> {
    let (sender, received) = mpsc::channel();
    // The events stream ends the merged one: its end is marked by a `None`, so the loop stops
    // (and the channel disconnects) when the backend stops, whatever the tool server does.
    let events = events
        .map(|event| Some(Incoming::Event(event)))
        .chain(stream::once(future::ready(None)));
    let tool_calls = tool_calls.map(|call| Some(Incoming::Tool(call)));
    let files = files.map(|event| Some(Incoming::Files(event)));
    let mut merged = stream::select(events, stream::select(tool_calls, files));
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
