//! The ACP v2 client of one session's connection, and the connector that starts it.
//!
//! [`run_session`] spawns the adapter and initializes it with ACP v2. An agent that answers
//! with protocol version 1 is handed to the v1 client of [`crate::protocol::v1`] on the same
//! process, which translates its traffic into the v2 values the shared code of
//! [`crate::connection`] reads. Either client then runs the one session loop of
//! [`crate::protocol`] over its protocol version. When either ends the connection with
//! [`Ending::Restart`], the adapter is started once more with the arguments it carries, and the
//! session is opened on that process.
//!
//! The v2 client takes the agent's profile from its `initialize` answer ([`for_agent`]) and
//! calls its hooks, so what differs for one agent is its profile's. It reads from the same
//! answer whether the agent takes a system prompt ([`takes_system_prompt`]: it advertises
//! `capabilities.session.systemPrompt`) and hands that to the session loop. It creates or
//! resumes the session with Partitur's MCP tool server registered (unless the profile says
//! otherwise), the `_meta` the profile opens sessions with
//! ([`crate::agent::AgentProfile::session_meta`]) and, when the loop gives it a text for the
//! system prompt, the standard `systemPrompt` holding that text as one text block in append
//! mode, on `session/new` and on `session/resume` alike; the history of a resumed session is
//! replayed from the start. Updates the profile drops ([`dropped`]) never reach the gate, and
//! every notification of a method v2 does not define is forwarded as the v2 update its profile
//! reads in it, if any ([`crate::agent::AgentProfile::vendor_notification`]).
//!
//! A session in [`ToolRole::Checker`] works in the empty `work` folder under its session's
//! folder, which goes with the session. Without a session folder it is not opened, and its
//! request fails.
//!
//! A turn ends when the agent reports its foreground work idle, not when the prompt is
//! answered: the agent takes a prompt in at once, and it may also start work of its own, for
//! example once a background command finishes, so the answer to a prompt reports nothing but
//! a refusal. A cancel cancels the turn and every subagent the agent lists as running. An
//! adapter that says so in its `initialize` answer serves widgets, which the session then
//! lists once it is admitted.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v2::schema::{
    self, CancelSessionNotification, CancelledPermissionOutcome, ContentBlock, Implementation,
    InitializeRequest, InitializeResponse, McpServer, NewSessionRequest, PromptRequest, ReplayFrom,
    ReplayFromStart, RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    ResumeSessionRequest, SelectedPermissionOutcome, SessionConfigOption, SessionConfigOptionValue,
    SetSessionConfigOptionRequest, SystemPrompt, UpdateSessionNotification,
};
use agent_client_protocol::v2::{ConnectionTo, Responder};
use agent_client_protocol::{Agent, Client, ConnectTo, UntypedMessage};
use partitur_core::{PermissionAnswer, Rejection, SessionSetup, ToolEndpoint, ToolRole};
use tokio::sync::mpsc;

use crate::agent::{AgentKind, dropped, for_agent, initialize_meta, restart_args, start_args};
use crate::connection::{
    Ending, Gate, Open, Opening, SessionCommand, SessionFolder, SessionStart, Shared,
    ask_permission, ending_event, follow, forward, forward_vendor, list_widget_tools,
    settle_refusal, transport,
};
use crate::permissions::{Answer, PermissionIds};
use crate::protocol::v1::V1Client;
use crate::protocol::{OpenSession, Opened, Protocol, drive};
use crate::runtime::{
    AcpConfig, Reporter, lock, remove_session_folder, session_folder, write_session_folder,
};

/// The `_meta` that carries the text of `rejection` beside the answer to a permission request, as
/// `partitur.rejection`. Partitur's patched adapter gives it to the agent as the reason.
fn rejection_meta(rejection: &Rejection) -> schema::Meta {
    let carried = serde_json::json!({ "rejection": rejection.as_str() });
    schema::Meta::from_iter([("partitur".to_owned(), carried)])
}

impl Answer for Responder<RequestPermissionResponse> {
    fn answer(self, answer: PermissionAnswer) -> Result<(), agent_client_protocol::Error> {
        let outcome = match answer.option() {
            Some(option) => RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(
                option.as_str().to_owned(),
            )),
            None => RequestPermissionOutcome::Cancelled(CancelledPermissionOutcome::new()),
        };
        let response = RequestPermissionResponse::new(outcome);
        self.respond(match &answer {
            PermissionAnswer::Rejected { rejection, .. } => {
                response.meta(rejection_meta(rejection))
            }
            PermissionAnswer::Chosen(_) | PermissionAnswer::Cancelled => response,
        })
    }
}

/// Whether the adapter that answered `initialize` with `response` serves widgets: it says so
/// in `_meta.partitur.widgets`.
fn serves_widgets(response: &InitializeResponse) -> bool {
    let widgets = response.meta.as_ref().and_then(|meta| {
        let widgets = meta.get("partitur")?.get("widgets")?;
        Some(widgets)
    });
    widgets.is_some_and(|widgets| !widgets.is_null())
}

/// Whether the agent that answered `initialize` with `initialized` takes a system prompt in
/// the requests that open a session: it advertises `capabilities.session.systemPrompt`.
fn takes_system_prompt(initialized: &InitializeResponse) -> bool {
    let session = initialized.capabilities.session.as_ref();
    session.is_some_and(|session| session.system_prompt.is_some())
}

/// The standard `systemPrompt` that has the agent append `text`, as one text block, to its own
/// instructions.
fn appended(text: String) -> SystemPrompt {
    SystemPrompt::new(vec![ContentBlock::from(text)])
}

/// The request creating a session in `cwd`, with `servers`, with `system_prompt` appended to
/// the agent's own when there is one, and `meta`, the profile's
/// [`crate::agent::AgentProfile::session_meta`].
fn new_session_request(
    cwd: PathBuf,
    servers: Vec<McpServer>,
    system_prompt: Option<String>,
    meta: Option<schema::Meta>,
) -> NewSessionRequest {
    NewSessionRequest::new(cwd)
        .mcp_servers(servers)
        .system_prompt(system_prompt.map(appended))
        .meta(meta)
}

/// The request resuming the session `id` in `cwd` with its history replayed from the start,
/// with `servers` and `system_prompt`: an agent knows a session's MCP servers and its system
/// prompt only from the request that opens it. It carries `meta`, the profile's
/// [`crate::agent::AgentProfile::session_meta`].
fn resume_session_request(
    id: schema::SessionId,
    cwd: PathBuf,
    servers: Vec<McpServer>,
    system_prompt: Option<String>,
    meta: Option<schema::Meta>,
) -> ResumeSessionRequest {
    ResumeSessionRequest::new(id, cwd)
        .mcp_servers(servers)
        .system_prompt(system_prompt.map(appended))
        .meta(meta)
        .replay_from(ReplayFrom::Start(ReplayFromStart::new()))
}

/// The client the connector runs for an agent that speaks ACP v2.
struct V2Client {
    /// The state its handlers and command loop share.
    shared: Arc<Shared>,
    /// What opening the session needs.
    opening: Arc<Opening>,
    /// The arguments the agent process was started with.
    args: Arc<[String]>,
    /// The agent the backend runs, when it is known before the agent says.
    agent: Option<AgentKind>,
}

impl ConnectTo<Agent> for V2Client {
    async fn connect_to(
        self,
        agent: impl ConnectTo<Client>,
    ) -> Result<(), agent_client_protocol::Error> {
        let Self {
            shared,
            opening,
            args,
            agent: known,
        } = self;
        let notifications = Arc::clone(&shared);
        let permission_requests = Arc::clone(&shared);
        let asking = Arc::clone(&opening);
        let vendor = Arc::clone(&shared);
        Client
            .v2()
            .on_receive_notification(
                async move |notification: UpdateSessionNotification, cx: ConnectionTo<Agent>| {
                    let shared = &notifications;
                    let profile = *lock(&shared.profile);
                    if dropped(profile, &notification.update) {
                        return Ok(());
                    }
                    let id = notification.session_id.clone();
                    let follow_up = forward(&shared.gate, &shared.reporter, profile, notification);
                    follow(&cx, shared, &id, follow_up)
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .on_receive_notification(
                async move |message: UntypedMessage, _cx| {
                    forward_vendor(&vendor, &message);
                    Ok(())
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .on_receive_request(
                async move |request: RequestPermissionRequest, responder, _cx| {
                    let shared = &permission_requests;
                    let profile = *lock(&shared.profile);
                    let (permissions, reporter) = (&shared.permissions, &shared.reporter);
                    let cwd = &asking.cwd;
                    ask_permission(permissions, reporter, profile, cwd, &request, responder);
                    Ok(())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .connect_with(agent, async |cx: ConnectionTo<Agent>| {
                let initialized = cx
                    .send_request(initialize_request(known))
                    .block_task()
                    .await?;
                let profile = for_agent(Some(initialized.info.name.as_str()));
                tracing::debug!(profile = profile.label(), "agent profile");
                *lock(&shared.profile) = profile;
                if let Some(args) =
                    restart_args(profile, opening.setup.role, opening.uninstructed(), &args)
                {
                    opening.end(Ending::Restart(args));
                    return Ok(());
                }
                lock(&shared.gate).widgets = serves_widgets(&initialized);
                let takes = takes_system_prompt(&initialized);
                let commands = opening.commands()?;
                let v2 = V2 {
                    cx,
                    shared: Arc::clone(&shared),
                    setup: Arc::clone(&opening.setup),
                };
                let ending = drive(v2, &shared, &opening, commands, profile, &args, takes).await?;
                opening.end(ending);
                Ok(())
            })
            .await
    }
}

/// The v2 `initialize` of a backend running `agent`. It carries the `_meta` keys decided
/// before the agent answers ([`initialize_meta`]): those of the backend's profile, or of every
/// profile when its agent is not known, each agent being expected to ignore the others'. The
/// connector reuses the connection for the v1 client only when the v1 `initialize` is this
/// one, and that one carries them too.
pub(crate) fn initialize_request(agent: Option<AgentKind>) -> InitializeRequest {
    InitializeRequest::new(
        ProtocolVersion::V2,
        Implementation::new("partitur", env!("CARGO_PKG_VERSION")),
    )
    .capabilities(schema::ClientCapabilities::new().meta(initialize_meta(agent)))
}

/// How often an agent's process was started again for other arguments, at most once.
#[derive(Debug, Default)]
struct Restarts {
    /// Whether the one restart was used.
    used: bool,
}

/// What follows a connection that ended.
#[derive(Debug)]
enum Next {
    /// The agent is started again with these arguments.
    Restart(Vec<String>),
    /// The session ended like this.
    Ended(Result<Ending, agent_client_protocol::Error>),
}

impl Restarts {
    /// What follows a connection that went as `connected` says and whose command loop ended
    /// with `ending`. An agent that asked for other arguments ([`Ending::Restart`]) is started
    /// again, its discarded process's exit, however it went, being no ending of the session.
    /// It is started again once only: every start costs a process, so a second request ends
    /// the session with an internal error instead.
    fn next(
        &mut self,
        connected: Result<(), agent_client_protocol::Error>,
        ending: Ending,
    ) -> Next {
        match ending {
            Ending::Restart(args) if !self.used => {
                self.used = true;
                Next::Restart(args)
            }
            Ending::Restart(_) => Next::Ended(Err(agent_client_protocol::Error::internal_error()
                .data("the agent asked to be started again a second time"))),
            ending => Next::Ended(connected.map(|()| ending)),
        }
    }
}

/// The name of a command checker's empty working folder inside its session folder.
const CHECKER_WORK_FOLDER: &str = "work";

/// Runs one session from spawning its adapter until its connection ends, then reports how
/// it ended and forgets the session, all through `reporter`, the session's current
/// connection when the runtime opened this one. Its permission requests take their ids from
/// `permission_ids`. The session is opened with the tool server at `tools`, and when
/// `uninstructed`, the backend's instructions folder not prepared, the user is told its
/// session folder could not be written, and no folder is written for the connection: its run
/// folder would hold no lock, so another Partitur preparing the folder could remove it at
/// any time.
///
/// With an instructions folder that was prepared, the session's files are written to a folder of this
/// connection's own in this process's run folder (`sessions/<process id>/`,
/// [`session_folder`]) before the adapter starts, which is named to it, and that folder is
/// removed once the connection ended. A folder that cannot be written is
/// logged, names nothing to the adapter, and tells the user as `uninstructed` does. What
/// became of the folder ([`SessionFolder`]) goes to the session loop with the [`Opening`]: a
/// backend without an instructions folder has none, and its session is told nothing.
///
/// The connection starts with ACP v2; an agent that answers with v1 continues on the same
/// process with the v1 client. When either client ends the connection with
/// [`Ending::Restart`], the adapter is started once more with the arguments it carries, and the
/// session is opened on that process.
pub(crate) async fn run_session(
    config: Arc<AcpConfig>,
    start: SessionStart,
    commands: mpsc::UnboundedReceiver<SessionCommand>,
    reporter: Reporter,
    permission_ids: PermissionIds,
    tools: ToolEndpoint,
    uninstructed: bool,
) {
    let SessionStart {
        request,
        open,
        cwd,
        setup,
        ..
    } = start;
    let role = setup.role;
    let session = reporter.session();
    let folder = config
        .instructions_dir
        .as_deref()
        .filter(|_| !uninstructed)
        .map(|dir| session_folder(dir, session, reporter.generation()));
    let state = folder_state(folder.as_deref(), &setup, uninstructed).await;
    // Only a folder that was written is named to the agent.
    let instructions: Option<Arc<Path>> = match state {
        SessionFolder::Written => folder.as_deref().map(Arc::from),
        SessionFolder::Unwritten | SessionFolder::Absent => None,
    };
    // A checker works in an empty folder of its own below the session's folder, which goes
    // with it. Without the session's folder it is not opened at all.
    let mut cwd = cwd;
    if role == ToolRole::Checker {
        let work = checker_folder(instructions.as_deref()).await;
        let Some(work) = work else {
            if let Some(folder) = folder {
                remove_connection_folder(folder).await;
            }
            let error = agent_client_protocol::Error::internal_error()
                .data("a command checker needs an empty folder, and none could be made");
            tracing::info!(%session, "a command checker has no folder to work in");
            reporter.retire(|live| ending_event(request, session.clone(), live, Err(error)));
            return;
        };
        cwd = work;
    }
    let setup = Arc::new(setup);
    let gate: Arc<Mutex<Gate>> = Arc::default();
    let v2 = Arc::new(Shared::new(
        reporter.clone(),
        Arc::clone(&gate),
        Arc::clone(&permission_ids),
    ));
    let v1 = Arc::new(Shared::new(reporter.clone(), gate, permission_ids));
    let opening = Arc::new(Opening::new(
        request,
        open,
        cwd,
        tools,
        Arc::clone(&setup),
        state,
        commands,
    ));
    // An agent known before it starts is started with what it would be started again with.
    let mut args = start_args(&config, role, opening.uninstructed(), &config.args)
        .unwrap_or_else(|| config.args.clone());
    let mut restarts = Restarts::default();
    let result = loop {
        if args != config.args {
            tracing::info!(%session, "starting the orchestrator's agent without editing tools");
        }
        let (v2, v1) = (Arc::clone(&v2), Arc::clone(&v1));
        let (v2_opening, v1_opening) = (Arc::clone(&opening), Arc::clone(&opening));
        let spawned = Arc::new(AcpConfig {
            args: args.clone(),
            ..AcpConfig::clone(&config)
        });
        let agent = spawned.agent;
        let started: Arc<[String]> = args.into();
        let v2_args = Arc::clone(&started);
        let tools = opening.tools.clone();
        let instructions = instructions.clone();
        let connected = Client
            .protocol_connector()
            .with_v2(move || V2Client {
                shared: Arc::clone(&v2),
                opening: Arc::clone(&v2_opening),
                args: Arc::clone(&v2_args),
                agent,
            })
            .with_v1(move || V1Client {
                shared: Arc::clone(&v1),
                opening: Arc::clone(&v1_opening),
                args: Arc::clone(&started),
                agent,
            })
            .connect_to(move || transport(&spawned, role, &tools, instructions.as_deref()))
            .await;
        match restarts.next(connected, opening.ending()) {
            Next::Restart(next) => args = next,
            Next::Ended(result) => break result,
        }
    };
    if let Some(folder) = folder {
        remove_connection_folder(folder).await;
    }
    // An agent that failed may name its tool server in the text it ended with.
    let ended = opening.tools.redacted(&format!("{result:?}"));
    tracing::info!(%session, result = %ended, "ACP session ended");
    reporter.retire(|live| ending_event(request, session.clone(), live, result));
}

/// What became of the connection's `folder`: one that is there is written for a session opened
/// with `setup` ([`write_connection_folder`]). Without one the backend has no instructions
/// folder, unless `uninstructed` says that it has one which could not be prepared.
async fn folder_state(
    folder: Option<&Path>,
    setup: &SessionSetup,
    uninstructed: bool,
) -> SessionFolder {
    match folder {
        Some(folder) => SessionFolder::tried(write_connection_folder(folder, setup).await),
        None => SessionFolder::untried(uninstructed),
    }
}

/// Writes the files of a session opened with `setup` to the connection's `folder` on a
/// blocking thread, so a slow data folder holds up none of the runtime's other tasks, and
/// returns whether it did; a failure is logged.
async fn write_connection_folder(folder: &Path, setup: &SessionSetup) -> bool {
    let (target, setup) = (folder.to_path_buf(), setup.clone());
    let written = tokio::task::spawn_blocking(move || write_session_folder(&target, &setup))
        .await
        .unwrap_or_else(|error| Err(std::io::Error::other(error)));
    written
        .inspect_err(|error| {
            let shown = folder.display();
            tracing::error!(folder = %shown, error = %error, "failed to write the session's instructions");
        })
        .is_ok()
}

/// Makes the empty `work` folder (an existing one is a failure, so it is empty) of a command
/// checker under the connection's `folder`, on a blocking thread, and returns it; `None` when there
/// is no folder or it could not be made, which is logged.
async fn checker_folder(folder: Option<&Path>) -> Option<PathBuf> {
    let work = folder?.join(CHECKER_WORK_FOLDER);
    let target = work.clone();
    tokio::task::spawn_blocking(move || std::fs::create_dir(target))
        .await
        .unwrap_or_else(|error| Err(std::io::Error::other(error)))
        .inspect_err(|error| {
            let shown = work.display();
            tracing::error!(folder = %shown, error = %error, "failed to make the checker's folder");
        })
        .ok()?;
    Some(work)
}

/// Removes the connection's `folder` on a blocking thread; a failure is logged.
async fn remove_connection_folder(folder: PathBuf) {
    let shown = folder.display().to_string();
    let removed = tokio::task::spawn_blocking(move || remove_session_folder(&folder))
        .await
        .unwrap_or_else(|error| Err(std::io::Error::other(error)));
    if let Err(error) = removed {
        tracing::warn!(folder = %shown, error = %error, "failed to remove the session's instructions");
    }
}

/// The v2 requests of an open session, over the connection `cx`.
#[derive(Clone)]
struct V2 {
    /// The connection to the adapter.
    cx: ConnectionTo<Agent>,
    /// The state its handlers and command loop share.
    shared: Arc<Shared>,
    /// What the session is opened with, its instructions among it.
    setup: Arc<SessionSetup>,
}

impl Protocol for V2 {
    async fn open(&self, request: OpenSession) -> Result<Opened, agent_client_protocol::Error> {
        let OpenSession {
            open,
            cwd,
            mcp_servers,
            system_prompt,
        } = request;
        let meta = lock(&self.shared.profile).session_meta(&self.setup);
        Ok(match open {
            Open::New => {
                let request = new_session_request(cwd, mcp_servers, system_prompt, meta);
                let response = self.cx.send_request(request).block_task().await?;
                Opened {
                    id: response.session_id,
                    config: response.config_options,
                }
            }
            Open::Load(id) => {
                let id = schema::SessionId::new(id.as_str().to_owned());
                let request =
                    resume_session_request(id.clone(), cwd, mcp_servers, system_prompt, meta);
                let response = self.cx.send_request(request).block_task().await?;
                Opened {
                    id,
                    config: response.config_options,
                }
            }
        })
    }

    /// Asks an adapter that serves widgets for the tools that declare one.
    fn admitted(&self, id: &schema::SessionId) -> Result<(), agent_client_protocol::Error> {
        if lock(&self.shared.gate).widgets {
            list_widget_tools(&self.cx, &self.shared, id)?;
        }
        Ok(())
    }

    fn set_config(
        &self,
        id: &schema::SessionId,
        option: &str,
        value: &str,
    ) -> impl Future<Output = Result<Vec<SessionConfigOption>, agent_client_protocol::Error>>
    + Send
    + 'static {
        let change = self.cx.send_request(SetSessionConfigOptionRequest::new(
            id.clone(),
            option.to_owned(),
            SessionConfigOptionValue::id(value.to_owned()),
        ));
        async move {
            change
                .block_task()
                .await
                .map(|response| response.config_options)
        }
    }

    /// The adapter takes a prompt in at once and reports the turn's end in the session's
    /// state, so its answer reports nothing but a refusal. A prompt sent while the agent
    /// already works on a turn of its own, one whose start had not reached the core yet, is
    /// held by the agent behind that work; the `idle` ending that work then ends the turn the
    /// core opened for the prompt, and the prompt's own work reads as a turn the agent started.
    fn prompt(
        &self,
        id: &schema::SessionId,
        prompt: Vec<ContentBlock>,
        answered: impl FnOnce() -> Result<(), agent_client_protocol::Error> + Send + 'static,
    ) -> Result<(), agent_client_protocol::Error> {
        lock(&self.shared.gate).prompted();
        let turn = self.cx.send_request(PromptRequest::new(id.clone(), prompt));
        let (gate, reporter) = (Arc::clone(&self.shared.gate), self.shared.reporter.clone());
        self.cx.spawn(async move {
            if let Err(error) = turn.block_task().await {
                settle_refusal(&gate, &reporter, &error);
            }
            answered()
        })
    }

    /// Cancels the session and every subagent the agent lists as running.
    fn cancel(&self, id: &schema::SessionId) -> Result<(), agent_client_protocol::Error> {
        let subagents: Vec<schema::SessionId> =
            lock(&self.shared.gate).state.subagents().cloned().collect();
        std::iter::once(id.clone())
            .chain(subagents)
            .try_for_each(|session| {
                self.cx
                    .send_notification(CancelSessionNotification::new(session))
            })
    }

    fn spawn(
        &self,
        task: impl Future<Output = Result<(), agent_client_protocol::Error>> + Send + 'static,
    ) -> Result<(), agent_client_protocol::Error> {
        self.cx.spawn(task)
    }

    fn closed(&self) -> impl Future<Output = ()> + Send {
        self.cx.incoming_closed()
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic
    )]

    use super::*;
    use crate::agent::AgentProfile;
    use crate::agent::claude::Claude;

    #[test]
    fn only_an_adapter_saying_so_serves_widgets() {
        let response = |meta: Option<serde_json::Value>| {
            InitializeResponse::new(ProtocolVersion::V2, Implementation::new("a", "1"))
                .meta(meta.and_then(|meta| meta.as_object().cloned()))
        };
        let widgets = |value| response(Some(serde_json::json!({"partitur": {"widgets": value}})));
        assert!(serves_widgets(&widgets(serde_json::json!(1))));
        assert!(!serves_widgets(&widgets(serde_json::Value::Null)));
        assert!(!serves_widgets(&response(Some(
            serde_json::json!({"partitur": {}})
        ))));
        assert!(!serves_widgets(&response(Some(serde_json::json!({})))));
        assert!(!serves_widgets(&response(None)));
    }

    #[test]
    fn both_opening_requests_carry_the_servers_and_resume_replays() {
        let cwd = PathBuf::from("/work");
        let servers = crate::protocol::mcp_servers(
            &ToolEndpoint {
                url: "http://127.0.0.1:4711/session".to_owned(),
                token: "abc".to_owned(),
            },
            crate::agent::TokenPlace::Header,
        );
        let id = schema::SessionId::new("b-1");

        assert_eq!(
            new_session_request(cwd.clone(), servers.clone(), None, None).mcp_servers,
            servers
        );
        let resume = resume_session_request(id.clone(), cwd.clone(), servers.clone(), None, None);
        assert_eq!(resume.mcp_servers, servers);
        assert_eq!(
            resume.replay_from,
            Some(ReplayFrom::Start(ReplayFromStart::new()))
        );
        assert_eq!(
            (resume.session_id, resume.cwd),
            (id, schema::AbsolutePath::from(cwd))
        );
    }

    #[test]
    fn both_opening_requests_carry_the_profiles_session_meta() {
        let cwd = PathBuf::from("/work");
        let setup = partitur_core::SessionSetup {
            role: partitur_core::ToolRole::Orchestrator,
            instructions: "the session's text".to_owned(),
        };
        let expected = Claude.session_meta(&setup);
        let id = || schema::SessionId::new("b-1");
        let new = new_session_request(cwd.clone(), Vec::new(), None, expected.clone());
        let resume = resume_session_request(id(), cwd.clone(), Vec::new(), None, expected.clone());
        assert!(expected.is_some());
        assert_eq!(new.meta, expected);
        assert_eq!(resume.meta, expected);
        let new = new_session_request(cwd.clone(), Vec::new(), None, None);
        let resume = resume_session_request(id(), cwd, Vec::new(), None, None);
        assert_eq!((new.meta, resume.meta), (None, None));
    }

    #[test]
    fn both_opening_requests_carry_the_system_prompt_as_one_appended_text() {
        let cwd = PathBuf::from("/work");
        let id = || schema::SessionId::new("b-1");
        let text = || Some("the session's text".to_owned());
        let new = new_session_request(cwd.clone(), Vec::new(), text(), None);
        let resume = resume_session_request(id(), cwd.clone(), Vec::new(), text(), None);
        let expected = serde_json::json!({
            "mode": "append",
            "content": [{"type": "text", "text": "the session's text"}],
        });
        assert_eq!(
            serde_json::to_value(&new).unwrap()["systemPrompt"],
            expected
        );
        assert_eq!(
            serde_json::to_value(&resume).unwrap()["systemPrompt"],
            expected
        );
        // Without a text the requests carry no system prompt at all.
        let new = new_session_request(cwd.clone(), Vec::new(), None, None);
        let resume = resume_session_request(id(), cwd, Vec::new(), None, None);
        assert_eq!((new.system_prompt, resume.system_prompt), (None, None));
    }

    #[test]
    fn an_agent_takes_a_system_prompt_when_it_advertises_one() {
        let answer = |session: Option<schema::SessionCapabilities>| {
            let answer =
                InitializeResponse::new(ProtocolVersion::V2, Implementation::new("a", "1"));
            match session {
                Some(session) => {
                    answer.capabilities(schema::AgentCapabilities::new().session(session))
                }
                None => answer,
            }
        };
        let advertised = schema::SessionCapabilities::new()
            .system_prompt(schema::SessionSystemPromptCapabilities::new());
        assert!(takes_system_prompt(&answer(Some(advertised))));
        assert!(!takes_system_prompt(&answer(Some(
            schema::SessionCapabilities::new()
        ))));
        assert!(!takes_system_prompt(&answer(None)));
    }

    #[test]
    fn an_agent_that_needs_other_arguments_is_started_again_with_them() {
        let mut restarts = Restarts::default();

        let next = restarts.next(Ok(()), Ending::Restart(vec!["second".to_owned()]));

        assert!(matches!(next, Next::Restart(args) if args == ["second"]));
        let closed = restarts.next(Ok(()), Ending::Closed);
        assert!(matches!(closed, Next::Ended(Ok(Ending::Closed))));
    }

    #[test]
    fn an_agent_is_started_again_only_once() {
        let again = || Ending::Restart(vec!["again".to_owned()]);
        let mut restarts = Restarts::default();
        assert!(matches!(restarts.next(Ok(()), again()), Next::Restart(_)));

        let second = restarts.next(Ok(()), again());

        let Next::Ended(Err(error)) = second else {
            panic!("{second:?}");
        };
        assert!(format!("{error:?}").contains("started again"), "{error:?}");
        assert!(matches!(
            restarts.next(Ok(()), again()),
            Next::Ended(Err(_))
        ));
    }

    #[test]
    fn a_connection_that_failed_ends_the_session_with_its_error() {
        let failed = Err(agent_client_protocol::Error::internal_error());
        let next = Restarts::default().next(failed, Ending::AgentExited);

        assert!(matches!(next, Next::Ended(Err(_))));
    }
}
