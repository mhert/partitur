//! The one session loop both protocol versions run, over a small [`Protocol`] each implements.
//!
//! Once the agent answered `initialize`, [`drive`] opens the session as the [`Opening`] says,
//! with Partitur's tool server registered ([`mcp_servers`], built once for either version)
//! unless the agent's profile has it learn of the server otherwise
//! ([`AgentProfile::registers_tools_in_session`]), lets the session's notifications reach its
//! gate, keeps it asking before it acts, reports it to the core and then executes the session's
//! commands until the runtime drops them or the agent goes away. An agent whose profile is kept
//! asking by its process environment ([`Asking::EnsuredAtStart`]) gets no config option switched
//! and no notice that it is not kept asking. The protocol only sends: the v2 client of [`v2`]
//! and the v1 client of [`v1`] implement it, the v1 one translating its values to and from the
//! v2 ones this loop reads.
//!
//! A session in [`ToolRole::Checker`] is opened with no tool server registered, and only on an
//! agent whose profile [`AgentProfile::checks_commands`]; any other agent fails the request
//! with `only Claude Code can check commands`.
//!
//! A command is executed without waiting for the agent, so a cancel or a permission answer is
//! never stuck behind a running turn. A config change reports the options the agent answered
//! with, or why it refused, once it answers.
//!
//! An agent whose profile holds prompts ([`AgentProfile::holds_prompts`]), over either version,
//! answers a prompt only once the session is idle, background work included, and a prompt sent
//! while an earlier one is unanswered cancels the earlier one. So for it a prompt is sent only
//! while no earlier one is unanswered; until then it is held, the turn the core opened for it
//! open, and the held prompts are sent one at a time, in order, each once the one before is
//! answered. A cancel drops the held prompts, which end as cancelled: their turn ends with the
//! agent's, or at once when the agent's turn already ended; then it cancels the agent's turn.
//! Any other agent gets every prompt at once.
//!
//! How the session's text reaches the agent is one rule's to say ([`delivery`]), which the loop
//! asks once and only acts on. A text for the system prompt goes into the request that opens
//! the session ([`OpenSession::system_prompt`]), whether it creates or resumes it. A text for
//! the first prompt goes out as its own text block ahead of the first prompt actually sent; a
//! held prompt carries it only if it is the first one sent. Otherwise nothing is sent. Right
//! after the session is reported, the profile's [`AgentProfile::args_notice`] for the arguments
//! the agent was started with is reported as a notice.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use agent_client_protocol::v2::schema::{
    self, ContentBlock, HttpHeader, McpServer, McpServerHttp, SessionConfigOption,
};
use partitur_core::{AgentUpdate, TOOL_SERVER, ToolEndpoint, ToolRole};
use tokio::sync::mpsc;

use crate::agent::{AgentProfile, Asking, TokenPlace};
use crate::connection::{
    Ending, Gate, Open, Opening, SessionCommand, Shared, admit, asking_settings, config_change,
    notice_if_uninstructed, notice_unless_asking, open_gate, opened, respond_permission,
    settle_refusal,
};
use crate::delivery::{Delivery, delivery};
use crate::map::map_prompt;
use crate::permissions::Answer;
use crate::runtime::{Reporter, lock};

pub(crate) mod v1;
pub(crate) mod v2;

/// What opening a session asks of the agent: to create or to resume it, in a folder, with
/// MCP servers and, for an agent that takes one, a system prompt.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OpenSession {
    /// Whether to create or resume.
    pub(crate) open: Open,
    /// The directory the agent works in.
    pub(crate) cwd: PathBuf,
    /// The MCP servers the session is opened with.
    pub(crate) mcp_servers: Vec<McpServer>,
    /// The text the agent appends to its own system prompt, as one text block of the request's
    /// standard `systemPrompt`; `None` sends no `systemPrompt`.
    pub(crate) system_prompt: Option<String>,
}

/// What the agent answered to opening a session, in v2 values.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Opened {
    /// The session's id at the agent.
    pub(crate) id: schema::SessionId,
    /// The session's config.
    pub(crate) config: Vec<SessionConfigOption>,
}

/// The requests one protocol version sends for an open session, in v2 values.
///
/// Every method but [`Protocol::open`] returns at once, so the command loop never waits for the
/// agent; a value that is cheap to clone and shared by the tasks it spawns, like the connection
/// it wraps, implements it.
pub(crate) trait Protocol: Clone + Send + Sync + 'static {
    /// Creates or resumes the session as `request` says.
    ///
    /// # Errors
    ///
    /// Returns the agent's refusal, or the error of a request that cannot be sent.
    async fn open(&self, request: OpenSession) -> Result<Opened, agent_client_protocol::Error>;

    /// Follows up on the session `id`, once its notifications reach the gate. It is not part of
    /// [`Protocol::open`], as it must come after [`admit`] and before the asking settings.
    ///
    /// # Errors
    ///
    /// Returns the error of a request that cannot be sent.
    fn admitted(&self, id: &schema::SessionId) -> Result<(), agent_client_protocol::Error>;

    /// Sets `option` of the session `id` to `value`; the future gives the config the agent
    /// answered with.
    fn set_config(
        &self,
        id: &schema::SessionId,
        option: &str,
        value: &str,
    ) -> impl Future<Output = Result<Vec<SessionConfigOption>, agent_client_protocol::Error>>
    + Send
    + 'static;

    /// Sends `prompt` to the session `id` and opens its turn. Once the agent answered it, the
    /// refusal, if it was one, has been settled through the session's gate, and the turn's end
    /// reported where the protocol reports it, `answered` runs.
    ///
    /// # Errors
    ///
    /// Returns the error of a request that cannot be sent.
    fn prompt(
        &self,
        id: &schema::SessionId,
        prompt: Vec<ContentBlock>,
        answered: impl FnOnce() -> Result<(), agent_client_protocol::Error> + Send + 'static,
    ) -> Result<(), agent_client_protocol::Error>;

    /// Cancels the session's running turn.
    ///
    /// # Errors
    ///
    /// Returns the error of a notification that cannot be sent.
    fn cancel(&self, id: &schema::SessionId) -> Result<(), agent_client_protocol::Error>;

    /// Runs `task` beside the command loop for as long as the connection lives.
    ///
    /// # Errors
    ///
    /// Returns the error of a connection that takes no more tasks.
    fn spawn(
        &self,
        task: impl Future<Output = Result<(), agent_client_protocol::Error>> + Send + 'static,
    ) -> Result<(), agent_client_protocol::Error>;

    /// Resolves once the agent closed its output.
    fn closed(&self) -> impl Future<Output = ()> + Send;
}

/// The name of the header that carries a session's token.
const AUTHORIZATION: &str = "Authorization";

/// The MCP servers a session is opened with: Partitur's tool server at `tools`, with the
/// session's token where `place` says: as the bearer token of the entry's `Authorization`
/// header, or as the last segment of its URL, then with no header.
pub(crate) fn mcp_servers(tools: &ToolEndpoint, place: TokenPlace) -> Vec<McpServer> {
    let server = match place {
        TokenPlace::Header => McpServerHttp::new(TOOL_SERVER, tools.url.clone())
            .headers(vec![HttpHeader::new(AUTHORIZATION, tools.bearer())]),
        TokenPlace::Url => McpServerHttp::new(TOOL_SERVER, tools.url_with_token()),
    };
    vec![McpServer::Http(server)]
}

/// The connection's main task, once the agent with `profile` answered `initialize`: opens the
/// session as `opening` says, with its tool server registered if the profile says so and its
/// text where [`delivery`] says, keeps it asking as the profile says, reports it, then runs its
/// commands. `takes_system_prompt` says the agent's `initialize` answer advertised the system
/// prompt capability.
///
/// # Errors
///
/// Returns the error that ended the connection.
pub(crate) async fn drive<P: Protocol, R: Answer>(
    protocol: P,
    shared: &Shared<R>,
    opening: &Opening,
    mut commands: mpsc::UnboundedReceiver<SessionCommand>,
    profile: &dyn AgentProfile,
    args: &[String],
    takes_system_prompt: bool,
) -> Result<Ending, agent_client_protocol::Error> {
    let open = opening.open.clone();
    let role = opening.setup.role;
    if role == ToolRole::Checker && !profile.checks_commands() {
        return Err(agent_client_protocol::Error::internal_error()
            .data("only Claude Code can check commands"));
    }
    let servers = if role != ToolRole::Checker && profile.registers_tools_in_session() {
        mcp_servers(&opening.tools, profile.token_place())
    } else {
        Vec::new()
    };
    let folder = opening.folder;
    let sent = delivery(profile, folder, takes_system_prompt, &open, &opening.setup);
    let (system_prompt, preamble) = match sent {
        Delivery::SystemPrompt(text) => (Some(text), None),
        Delivery::FirstPrompt(text) => (None, Some(text)),
        Delivery::File | Delivery::Nothing => (None, None),
    };
    let request = OpenSession {
        open: open.clone(),
        cwd: opening.cwd.clone(),
        mcp_servers: servers,
        system_prompt,
    };
    let Opened { id, config } = protocol.open(request).await?;
    // Notifications that arrive between the response and this point are dropped as not yet
    // the session's; the agent sends none there that the reported session would miss, as the
    // asking settings below answer with the whole config.
    admit(&shared.gate, id.clone());
    protocol.admitted(&id)?;
    let ensured = profile.asking() == Asking::EnsuredAtStart;
    let settings = if ensured {
        Vec::new()
    } else {
        asking_settings(&config)
    };
    let mut config = config;
    for (option, value) in &settings {
        config = protocol.set_config(&id, option, value).await?;
    }
    let event = opened(opening.request, &shared.reporter, &id, open);
    open_gate(&shared.gate, &shared.reporter, config, event);
    if !ensured {
        notice_unless_asking(&shared.reporter, &settings);
    }
    notice_if_uninstructed(&shared.reporter, opening.uninstructed());
    if let Some(notice) = profile.args_notice(args) {
        shared
            .reporter
            .update(AgentUpdate::Notice(notice.to_owned()));
    }
    let prompter = Prompter {
        protocol,
        gate: Arc::clone(&shared.gate),
        reporter: shared.reporter.clone(),
        id,
        prompts: Arc::default(),
        hold: profile.holds_prompts(),
        preamble: Arc::new(Mutex::new(preamble)),
    };
    loop {
        let command = tokio::select! {
            command = commands.recv() => command,
            () = prompter.protocol.closed() => return Ok(Ending::AgentExited),
        };
        let Some(command) = command else {
            return Ok(Ending::Closed);
        };
        execute(&prompter, shared, command)?;
    }
}

/// Executes one command without waiting for the agent.
fn execute<P: Protocol, R: Answer>(
    prompter: &Prompter<P>,
    shared: &Shared<R>,
    command: SessionCommand,
) -> Result<(), agent_client_protocol::Error> {
    match command {
        SessionCommand::Prompt(content) => prompter.prompt(map_prompt(content)),
        SessionCommand::Cancel => prompter.cancel(),
        SessionCommand::SetConfig { option, value } => {
            let protocol = &prompter.protocol;
            let change = protocol.set_config(&prompter.id, option.as_str(), value.as_str());
            let reporter = shared.reporter.clone();
            protocol.spawn(async move {
                reporter.update(config_change(option, value, change.await));
                Ok(())
            })
        }
        SessionCommand::RespondPermission { permission, answer } => {
            respond_permission(shared, permission, answer);
            Ok(())
        }
    }
}

/// The prompts of a session: whether one is unanswered, and the ones held behind it.
#[derive(Debug, Default)]
struct Prompts {
    /// Whether the agent has a prompt it has not answered yet.
    unanswered: bool,
    /// The prompts waiting for it, oldest first.
    held: VecDeque<Vec<ContentBlock>>,
}

/// Sends a session's prompts, when it holds them one at a time, each once the one before is
/// answered.
#[derive(Clone)]
struct Prompter<P> {
    /// The protocol the prompts go out in.
    protocol: P,
    /// The session's gate, which reports the turns.
    gate: Arc<Mutex<Gate>>,
    /// Reports to the core.
    reporter: Reporter,
    /// The session's id.
    id: schema::SessionId,
    /// The unanswered and the held prompts.
    prompts: Arc<Mutex<Prompts>>,
    /// Whether a prompt is held while an earlier one is unanswered.
    hold: bool,
    /// The text to put ahead of the first prompt sent, until it is.
    preamble: Arc<Mutex<Option<String>>>,
}

impl<P: Protocol> Prompter<P> {
    /// Sends `prompt` now, or, when the prompter holds prompts, holds it while an earlier
    /// prompt is unanswered. A held prompt's turn is open from now on, as the core opened it.
    fn prompt(&self, prompt: Vec<ContentBlock>) -> Result<(), agent_client_protocol::Error> {
        {
            let mut prompts = lock(&self.prompts);
            if std::mem::replace(&mut prompts.unanswered, true) && self.hold {
                prompts.held.push_back(prompt);
                drop(prompts);
                lock(&self.gate).prompted();
                return Ok(());
            }
        }
        self.send(prompt)
    }

    /// Sends `prompt`; once it is answered, the next held prompt goes out.
    fn send(&self, mut prompt: Vec<ContentBlock>) -> Result<(), agent_client_protocol::Error> {
        if let Some(preamble) = lock(&self.preamble).take() {
            prompt.insert(0, ContentBlock::from(preamble));
        }
        let prompter = self.clone();
        self.protocol
            .prompt(&self.id, prompt, move || prompter.answered())
    }

    /// Sends the next held prompt, if one waits, now that the unanswered one was answered.
    ///
    /// This runs beside the command loop. The prompt is sent with the prompts still locked, so
    /// a cancel either drops it first, or locks them only once it went out and then reaches the
    /// agent after it, cancelling it: a cancel never goes out between taking the prompt and
    /// sending it, which would leave it running.
    fn answered(&self) -> Result<(), agent_client_protocol::Error> {
        let mut prompts = lock(&self.prompts);
        let next = prompts.held.pop_front();
        prompts.unanswered = next.is_some();
        let sent = next.map_or(Ok(()), |prompt| self.send(prompt));
        drop(prompts);
        sent
    }

    /// Drops the held prompts, each ending as cancelled, and cancels the agent's turn.
    fn cancel(&self) -> Result<(), agent_client_protocol::Error> {
        let held = std::mem::take(&mut lock(&self.prompts).held);
        let cancelled = agent_client_protocol::Error::request_cancelled();
        for _ in held {
            settle_refusal(&self.gate, &self.reporter, &cancelled);
        }
        self.protocol.cancel(&self.id)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use std::future::{pending, ready};
    use std::pin::Pin;

    use agent_client_protocol::v2::schema::SessionConfigSelectOption;
    use futures::channel::mpsc::{UnboundedReceiver, unbounded};
    use partitur_core::{
        AgentUpdate, BackendEvent, BackendSessionId, ConfigId, ConfigValueId, PermissionAnswer,
        PermissionId, PromptContent, SessionId, SessionSetup, StopReason,
    };

    use super::*;
    use crate::agent::copilot::Copilot;
    use crate::agent::gemini::Gemini;
    use crate::agent::generic::Generic;
    use crate::agent::opencode::OpenCode;
    use crate::connection::{NO_DEFAULT_MODE_NOTICE, SessionFolder, UNINSTRUCTED_NOTICE};
    use crate::delivery::session_text;
    use crate::map::map_config_options;
    use crate::runtime::Connections;

    type Error = agent_client_protocol::Error;
    /// A task the protocol was asked to run.
    type Task = Pin<Box<dyn Future<Output = Result<(), Error>> + Send>>;
    /// What runs once a prompt is answered.
    type Answered = Box<dyn FnOnce() -> Result<(), Error> + Send>;

    /// What the loop asked of the protocol.
    #[derive(Debug, Clone, PartialEq)]
    enum Sent {
        Open(OpenSession),
        Config(String, String),
        Prompt(Vec<ContentBlock>),
        Cancel(schema::SessionId),
    }

    /// The session id the recording protocol opens.
    const ID: &str = "s-1";

    /// A protocol that records what it is asked, answers every opening and config change with
    /// `config`, and answers prompts only when the test says so.
    #[derive(Clone, Default)]
    struct Recording {
        sent: Arc<Mutex<Vec<Sent>>>,
        answers: Arc<Mutex<VecDeque<Answered>>>,
        tasks: Arc<Mutex<Vec<Task>>>,
        config: Vec<SessionConfigOption>,
        /// Whether the agent has closed its output.
        exited: bool,
    }

    impl Recording {
        fn sent(&self) -> Vec<Sent> {
            lock(&self.sent).clone()
        }

        /// Answers the oldest unanswered prompt.
        fn answer(&self) {
            let answered = lock(&self.answers).pop_front().expect("a prompt to answer");
            answered().unwrap();
        }

        /// The tasks the protocol was asked to run, taken.
        fn tasks(&self) -> Vec<Task> {
            std::mem::take(&mut *lock(&self.tasks))
        }
    }

    impl Protocol for Recording {
        async fn open(&self, request: OpenSession) -> Result<Opened, Error> {
            lock(&self.sent).push(Sent::Open(request));
            Ok(Opened {
                id: schema::SessionId::new(ID),
                config: self.config.clone(),
            })
        }

        fn admitted(&self, _id: &schema::SessionId) -> Result<(), Error> {
            Ok(())
        }

        fn set_config(
            &self,
            _id: &schema::SessionId,
            option: &str,
            value: &str,
        ) -> impl Future<Output = Result<Vec<SessionConfigOption>, Error>> + Send + 'static
        {
            let sent = Sent::Config(option.to_owned(), value.to_owned());
            lock(&self.sent).push(sent);
            ready(Ok(self.config.clone()))
        }

        fn prompt(
            &self,
            _id: &schema::SessionId,
            prompt: Vec<ContentBlock>,
            answered: impl FnOnce() -> Result<(), Error> + Send + 'static,
        ) -> Result<(), Error> {
            lock(&self.sent).push(Sent::Prompt(prompt));
            lock(&self.answers).push_back(Box::new(answered));
            Ok(())
        }

        fn cancel(&self, id: &schema::SessionId) -> Result<(), Error> {
            lock(&self.sent).push(Sent::Cancel(id.clone()));
            Ok(())
        }

        fn spawn(
            &self,
            task: impl Future<Output = Result<(), Error>> + Send + 'static,
        ) -> Result<(), Error> {
            lock(&self.tasks).push(Box::pin(task));
            Ok(())
        }

        fn closed(&self) -> impl Future<Output = ()> + Send {
            let exited = self.exited;
            async move {
                if !exited {
                    pending::<()>().await;
                }
            }
        }
    }

    /// A reporter of a fresh session and the events it sends.
    fn reporter() -> (Connections, Reporter, UnboundedReceiver<BackendEvent>) {
        let (events, inbox) = unbounded();
        let connections = Connections::default();
        let reporter = connections.claim(SessionId::new(), events);
        (connections, reporter, inbox)
    }

    fn drain(inbox: &mut UnboundedReceiver<BackendEvent>) -> Vec<BackendEvent> {
        std::iter::from_fn(|| inbox.try_recv().ok()).collect()
    }

    /// The prompt saying `text`.
    fn said(text: &str) -> Vec<ContentBlock> {
        vec![ContentBlock::from(text)]
    }

    /// A prompter over `protocol`, holding prompts when `hold`, and the events it reports.
    fn prompter(
        protocol: &Recording,
        hold: bool,
    ) -> (
        Connections,
        Prompter<Recording>,
        UnboundedReceiver<BackendEvent>,
    ) {
        let (connections, reporter, inbox) = reporter();
        let prompter = Prompter {
            protocol: protocol.clone(),
            gate: Arc::default(),
            reporter,
            id: schema::SessionId::new(ID),
            prompts: Arc::default(),
            hold,
            preamble: Arc::default(),
        };
        (connections, prompter, inbox)
    }

    #[test]
    fn without_holding_every_prompt_goes_out_at_once() {
        let protocol = Recording::default();
        let (_connections, prompter, _inbox) = prompter(&protocol, false);
        prompter.prompt(said("a")).unwrap();
        prompter.prompt(said("b")).unwrap();
        assert_eq!(
            protocol.sent(),
            [Sent::Prompt(said("a")), Sent::Prompt(said("b"))]
        );
    }

    #[test]
    fn a_held_prompt_goes_out_once_the_one_before_is_answered() {
        let protocol = Recording::default();
        let (_connections, prompter, _inbox) = prompter(&protocol, true);
        prompter.prompt(said("a")).unwrap();
        prompter.prompt(said("b")).unwrap();
        assert_eq!(protocol.sent(), [Sent::Prompt(said("a"))]);
        protocol.answer();
        assert_eq!(
            protocol.sent(),
            [Sent::Prompt(said("a")), Sent::Prompt(said("b"))]
        );
        // With every prompt answered, the next one goes out at once.
        protocol.answer();
        prompter.prompt(said("c")).unwrap();
        assert_eq!(
            protocol.sent(),
            [
                Sent::Prompt(said("a")),
                Sent::Prompt(said("b")),
                Sent::Prompt(said("c"))
            ]
        );
    }

    #[test]
    fn cancel_ends_the_held_prompts_and_cancels_the_agents_turn() {
        let protocol = Recording::default();
        let (_connections, prompter, mut inbox) = prompter(&protocol, true);
        prompter.prompt(said("a")).unwrap();
        prompter.prompt(said("b")).unwrap();
        prompter.prompt(said("c")).unwrap();
        prompter.cancel().unwrap();
        // The held prompts' turn, which no agent work holds open, ends once, cancelled.
        let session = prompter.reporter.session().clone();
        assert_eq!(
            drain(&mut inbox),
            [BackendEvent::Update {
                session,
                update: AgentUpdate::TurnEnded(StopReason::Cancelled),
            }]
        );
        // The held prompts never go out, not even once the agent answers.
        protocol.answer();
        assert_eq!(
            protocol.sent(),
            [
                Sent::Prompt(said("a")),
                Sent::Cancel(schema::SessionId::new(ID))
            ]
        );
    }

    /// A config whose `mode` offers [`crate::connection`]'s asking mode `default`.
    fn asking_config() -> Vec<SessionConfigOption> {
        vec![SessionConfigOption::select(
            "mode",
            "Mode",
            "auto",
            vec![
                SessionConfigSelectOption::new("default", "Default"),
                SessionConfigSelectOption::new("auto", "Auto"),
            ],
        )]
    }

    /// Runs [`drive`] over `protocol` for a session opened as `opening`, on `profile`, which
    /// takes a system prompt when `takes_system_prompt`, on the commands `commands`, then the
    /// tasks it spawned; gives how it ended and what it reported.
    fn run(
        protocol: &Recording,
        opening: &Opening,
        profile: &dyn AgentProfile,
        takes_system_prompt: bool,
        commands: mpsc::UnboundedReceiver<SessionCommand>,
    ) -> (Result<Ending, Error>, Vec<BackendEvent>, SessionId) {
        let (_connections, reporter, mut inbox) = reporter();
        let session = reporter.session().clone();
        let shared: Shared<v1::V1Responder> = Shared::new(reporter, Arc::default(), Arc::default());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let ending = runtime.block_on(drive(
            protocol.clone(),
            &shared,
            opening,
            commands,
            profile,
            &[],
            takes_system_prompt,
        ));
        for task in protocol.tasks() {
            runtime.block_on(task).unwrap();
        }
        (ending, drain(&mut inbox), session)
    }

    #[test]
    fn drive_opens_keeps_asking_reports_and_runs_the_commands_until_they_end() {
        let protocol = Recording {
            config: asking_config(),
            ..Recording::default()
        };
        let opening = Opening::for_test(Open::New, "http://tools", SessionFolder::Unwritten);
        let (commands, inbox) = mpsc::unbounded_channel();
        let model = (ConfigId::new("model"), ConfigValueId::new("opus"));
        commands
            .send(SessionCommand::SetConfig {
                option: model.0,
                value: model.1,
            })
            .unwrap();
        for text in ["a", "b"] {
            let prompt = vec![PromptContent::Text(text.to_owned())];
            commands.send(SessionCommand::Prompt(prompt)).unwrap();
        }
        commands.send(SessionCommand::Cancel).unwrap();
        commands
            .send(SessionCommand::RespondPermission {
                permission: PermissionId(9),
                answer: PermissionAnswer::Cancelled,
            })
            .unwrap();
        drop(commands);
        let (ending, events, session) = run(&protocol, &opening, &Generic, true, inbox);
        assert_eq!(ending.unwrap(), Ending::Closed);
        let id = schema::SessionId::new(ID);
        assert_eq!(
            protocol.sent(),
            [
                Sent::Open(OpenSession {
                    open: Open::New,
                    cwd: PathBuf::from("/work"),
                    mcp_servers: mcp_servers(&opening.tools, TokenPlace::Url),
                    system_prompt: Some(text()),
                }),
                Sent::Config("mode".to_owned(), "default".to_owned()),
                Sent::Config("model".to_owned(), "opus".to_owned()),
                Sent::Prompt(said("a")),
                Sent::Prompt(said("b")),
                Sent::Cancel(id),
            ]
        );
        let config = map_config_options(&asking_config());
        let update = |update| BackendEvent::Update {
            session: session.clone(),
            update,
        };
        assert_eq!(
            events,
            [
                BackendEvent::SessionCreated {
                    request: partitur_core::RequestId(7),
                    session: session.clone(),
                    backend_session: BackendSessionId::new(ID),
                    config: config.clone(),
                },
                update(AgentUpdate::Notice(UNINSTRUCTED_NOTICE.to_owned())),
                update(AgentUpdate::ConfigOptions(config)),
            ]
        );
    }

    #[test]
    fn drive_holds_prompts_as_the_profile_says() {
        let protocol = Recording::default();
        let opening = Opening::for_test(Open::New, "http://tools", SessionFolder::Written);
        let (commands, inbox) = mpsc::unbounded_channel();
        for text in ["a", "b"] {
            let prompt = vec![PromptContent::Text(text.to_owned())];
            commands.send(SessionCommand::Prompt(prompt)).unwrap();
        }
        drop(commands);
        let (ending, events, session) = run(&protocol, &opening, &Copilot, false, inbox);
        assert_eq!(ending.unwrap(), Ending::Closed);
        let prompts: Vec<Sent> = protocol
            .sent()
            .into_iter()
            .filter(|sent| matches!(sent, Sent::Prompt(_)))
            .collect();
        assert_eq!(prompts, [Sent::Prompt(said("a"))]);
        // Nothing keeps this session asking, which the user is told.
        assert!(events.contains(&BackendEvent::Update {
            session,
            update: AgentUpdate::Notice(NO_DEFAULT_MODE_NOTICE.to_owned()),
        }));
    }

    #[test]
    fn drive_registers_no_server_and_switches_nothing_for_a_profile_that_ensures_both() {
        let protocol = Recording {
            config: asking_config(),
            ..Recording::default()
        };
        let opening = Opening::for_test(Open::New, "http://tools", SessionFolder::Written);
        let (commands, inbox) = mpsc::unbounded_channel();
        drop(commands);
        let (ending, events, session) = run(&protocol, &opening, &OpenCode, true, inbox);
        assert_eq!(ending.unwrap(), Ending::Closed);
        // Its file carries the session's text, so the request carries none.
        assert_eq!(
            protocol.sent(),
            [Sent::Open(OpenSession {
                open: Open::New,
                cwd: PathBuf::from("/work"),
                mcp_servers: Vec::new(),
                system_prompt: None,
            })]
        );
        // Only the session's report: no option switched, no notice.
        assert_eq!(
            events,
            [BackendEvent::SessionCreated {
                request: partitur_core::RequestId(7),
                session,
                backend_session: BackendSessionId::new(ID),
                config: map_config_options(&asking_config()),
            }]
        );
    }

    #[test]
    fn a_profile_that_ensures_asking_gets_no_notice_without_options() {
        let protocol = Recording::default();
        let opening = Opening::for_test(Open::New, "http://tools", SessionFolder::Written);
        let (commands, inbox) = mpsc::unbounded_channel();
        drop(commands);
        let (_ending, events, _session) = run(&protocol, &opening, &OpenCode, false, inbox);
        // The session's report alone, with no notice after it.
        assert_eq!(events.len(), 1);
        assert!(matches!(events[0], BackendEvent::SessionCreated { .. }));
    }

    /// The profile of an agent Partitur does not know, which neither reads the instructions
    /// file nor shows a server's instructions, with an arguments notice, and its prompts held
    /// when `hold`.
    struct Unknown {
        hold: bool,
    }

    impl AgentProfile for Unknown {
        fn label(&self) -> &'static str {
            "unknown"
        }

        fn holds_prompts(&self) -> bool {
            self.hold
        }

        fn args_notice(&self, args: &[String]) -> Option<&'static str> {
            args.is_empty().then_some("no args")
        }
    }

    /// The text of the plain session [`Opening::for_test`] opens, with its tool guide.
    fn text() -> String {
        session_text(&SessionSetup::for_role(ToolRole::Plain), true)
    }

    /// What [`drive`] asked of the protocol for the session `opening` opens, on `profile`,
    /// which takes a system prompt when `takes_system_prompt`, after prompts `a` and `b`, each
    /// answered once it went out; and what it reported.
    fn driven(
        opening: &Opening,
        profile: &dyn AgentProfile,
        takes_system_prompt: bool,
    ) -> (Vec<Sent>, Vec<BackendEvent>) {
        let protocol = Recording::default();
        let (commands, inbox) = mpsc::unbounded_channel();
        for text in ["a", "b"] {
            let prompt = vec![PromptContent::Text(text.to_owned())];
            commands.send(SessionCommand::Prompt(prompt)).unwrap();
        }
        drop(commands);
        let (_ending, events, _session) =
            run(&protocol, opening, profile, takes_system_prompt, inbox);
        // A held prompt goes out once the one before is answered.
        protocol.answer();
        protocol.answer();
        (protocol.sent(), events)
    }

    /// The prompts among `sent`, oldest first.
    fn prompts_of(sent: &[Sent]) -> Vec<Vec<ContentBlock>> {
        sent.iter()
            .filter_map(|sent| match sent {
                Sent::Prompt(prompt) => Some(prompt.clone()),
                _ => None,
            })
            .collect()
    }

    /// The system prompt the session among `sent` was opened with.
    fn system_prompt_of(sent: &[Sent]) -> Option<String> {
        sent.iter().find_map(|sent| match sent {
            Sent::Open(request) => request.system_prompt.clone(),
            _ => None,
        })
    }

    /// An opening that loads a session.
    fn load() -> Open {
        Open::Load(BackendSessionId::new(ID))
    }

    #[test]
    fn a_created_sessions_first_prompt_carries_the_text_when_no_system_prompt_is_taken() {
        assert_eq!(Unknown { hold: false }.label(), "unknown");
        let opening = Opening::for_test(Open::New, "http://tools", SessionFolder::Absent);
        let (sent, _events) = driven(&opening, &Unknown { hold: false }, false);
        assert_eq!(system_prompt_of(&sent), None);
        assert_eq!(
            prompts_of(&sent),
            [
                vec![ContentBlock::from(text()), ContentBlock::from("a")],
                said("b")
            ]
        );
    }

    #[test]
    fn a_loaded_session_gets_no_text_when_no_system_prompt_is_taken() {
        let opening = Opening::for_test(load(), "http://tools", SessionFolder::Absent);
        let (sent, _events) = driven(&opening, &Unknown { hold: false }, false);
        assert_eq!(system_prompt_of(&sent), None);
        assert_eq!(prompts_of(&sent), [said("a"), said("b")]);
    }

    #[test]
    fn held_prompts_carry_the_text_only_once() {
        let opening = Opening::for_test(Open::New, "http://tools", SessionFolder::Absent);
        let (sent, _events) = driven(&opening, &Unknown { hold: true }, false);
        assert_eq!(
            prompts_of(&sent),
            [
                vec![ContentBlock::from(text()), ContentBlock::from("a")],
                said("b")
            ]
        );
    }

    #[test]
    fn an_agent_that_takes_a_system_prompt_gets_the_text_in_it_on_new_and_load() {
        for open in [Open::New, load()] {
            let opening = Opening::for_test(open, "http://tools", SessionFolder::Absent);
            let (sent, _events) = driven(&opening, &Unknown { hold: false }, true);
            assert_eq!(system_prompt_of(&sent), Some(text()));
            assert_eq!(prompts_of(&sent), [said("a"), said("b")]);
        }
    }

    #[test]
    fn an_agent_that_reads_its_written_file_is_sent_nothing_else() {
        let opening = Opening::for_test(Open::New, "http://tools", SessionFolder::Written);
        let (sent, _events) = driven(&opening, &Gemini, true);
        assert_eq!(system_prompt_of(&sent), None);
        assert_eq!(prompts_of(&sent), [said("a"), said("b")]);
        // Without the folder the same agent gets the text in its system prompt.
        let opening = Opening::for_test(Open::New, "http://tools", SessionFolder::Unwritten);
        let (sent, _events) = driven(&opening, &Gemini, true);
        assert_eq!(system_prompt_of(&sent), Some(text()));
    }

    #[test]
    fn the_args_notice_follows_the_report() {
        let opening = Opening::for_test(Open::New, "http://tools", SessionFolder::Absent);
        let (_sent, events) = driven(&opening, &Unknown { hold: false }, false);
        let notices: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                BackendEvent::SessionCreated { .. } => Some("created"),
                BackendEvent::Update {
                    update: AgentUpdate::Notice(notice),
                    ..
                } if notice == "no args" => Some("notice"),
                _ => None,
            })
            .collect();
        assert_eq!(notices, ["created", "notice"]);
    }

    #[test]
    fn drive_ends_when_the_agent_exits() {
        let protocol = Recording {
            exited: true,
            ..Recording::default()
        };
        let opening = Opening::for_test(load(), "http://t", SessionFolder::Absent);
        let (_commands, inbox) = mpsc::unbounded_channel();
        let (ending, events, session) = run(&protocol, &opening, &Generic, false, inbox);
        assert_eq!(ending.unwrap(), Ending::AgentExited);
        assert!(matches!(
            &events[0],
            BackendEvent::SessionLoaded { session: loaded, .. } if *loaded == session
        ));
    }

    fn tools() -> ToolEndpoint {
        ToolEndpoint {
            url: "http://127.0.0.1:9/s".into(),
            token: "abc".into(),
        }
    }

    #[test]
    fn the_header_form_keeps_the_url_and_adds_the_bearer_header() {
        assert_eq!(
            mcp_servers(&tools(), TokenPlace::Header),
            [McpServer::Http(
                McpServerHttp::new("partitur", "http://127.0.0.1:9/s")
                    .headers(vec![HttpHeader::new("Authorization", "Bearer abc")])
            )]
        );
    }

    #[test]
    fn the_url_form_ends_the_url_with_the_token_and_sends_no_header() {
        assert_eq!(
            mcp_servers(&tools(), TokenPlace::Url),
            [McpServer::Http(McpServerHttp::new(
                "partitur",
                "http://127.0.0.1:9/s/abc"
            ))]
        );
    }
}
