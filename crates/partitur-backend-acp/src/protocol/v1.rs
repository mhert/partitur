//! One session's connection to an agent that speaks ACP v1 only.
//!
//! The connector of [`crate::protocol::v2::run_session`] hands the connection to a
//! [`V1Client`] when the agent answers Partitur's v2 `initialize` with protocol version 1. The
//! client sends the v1 `initialize` with the same parameters, derived from the v2 one, so the
//! connector keeps the agent process it already started, then runs the session loop of
//! [`crate::protocol`] over v1: it creates the session with `session/new` or resumes it with
//! `session/load`, both with Partitur's MCP tool server registered (unless the profile says
//! otherwise, [`crate::agent::AgentProfile::registers_tools_in_session`]) and no `_meta`,
//! reports it to the core and executes the session's commands until the runtime drops them or
//! the agent goes away. Whether the agent takes a system prompt it reads from the `initialize`
//! answer ([`takes_system_prompt`]: it advertises
//! `agentCapabilities.sessionCapabilities.systemPrompt`) and hands to the session loop; a text
//! the loop then gives it for the system prompt goes into the standard `systemPrompt` of both
//! requests, as one text block in append mode.
//!
//! Everything the agent reports is translated by [`translate`] into the v2 values the v2 path
//! reads, and goes through the same gate, profile, session state and permission bookkeeping. A
//! resumed session's replay arrives before the `session/load` answer names the session, so it
//! is dropped as a v2 replay is. Before it is reported, the session is kept asking before it
//! acts by the settings [`crate::connection::asking_settings`] finds in its config, one at a
//! time, the last answer's config being the one reported: an agent that may start a session in
//! a mode that never asks, or with every tool allowed, gets its `mode` switched to the asking
//! one and `allow_all` to `off`. An agent offering none of them is reported with the notice
//! saying so, unless its profile keeps it asking from the process start
//! ([`crate::agent::Asking::EnsuredAtStart`]), which switches nothing and gives no notice.
//! An agent that reports only the legacy session `modes`, with no config options, has them shown
//! as a `mode` option ([`translate::with_modes`]), so that it is kept asking like any other: the
//! option is set with `session/set_mode`, the answer to which is the last config reported with
//! the new mode, and the agent's `current_mode_update` is reported as a change of that option,
//! with the rest of the last config, since every config update stands for the whole config.
//! An agent that offers a `mode` option of its own keeps it, and its legacy modes are ignored.
//! Widgets stay off: no v1 agent serves them.
//!
//! What differs for one agent is its profile's: the client takes the agent's
//! [`crate::agent::AgentProfile`] from its `initialize` answer and calls its hooks, so a v1
//! agent whose profile overrides none of them gets none of what follows.
//!
//! An orchestrator must not edit files or run commands. Its permission requests for that are
//! denied, but an agent may act without asking, so an orchestrator whose profile says so is
//! also started again with arguments that keep it from them, as is one whose profile asks for
//! that only when the instructions folder could not be written ([`crate::agent::restart_args`]).
//! The profile is known only from the `initialize` answer, so a client that finds an
//! orchestrator whose profile asks for that opens no session: it ends the connection, which
//! ends the process as any session's end does, and leaves [`Ending::Restart`] with those
//! arguments, on which [`crate::protocol::v2::run_session`] starts the process once more with
//! them, where the profile then asks for nothing. Nothing is reported for the discarded
//! process. Children and plain sessions start once, unchanged. An agent whose `initialize`
//! answer carries no `agentInfo` gets no profile of its own and so no restart: an orchestrator
//! on it keeps its editing and shell tools, and only the denial of its permission requests
//! protects it.
//!
//! An agent may report a call of an MCP tool with no name, titled `<server>-<tool>` (which its
//! profile reads, [`crate::agent::AgentProfile::titled_tool_name`]), ask permission for it
//! titled with the bare tool name, and ask about a subagent's call naming only its id. So the
//! client keeps what each tool call said about itself, by its id, a subagent's call included
//! although it is not shown, and a permission request takes the name, title and kind it leaves
//! out from there: a request about a call of Partitur's own tools is flagged as such, and one
//! about a subagent's edit asks with the kind `edit`.
//!
//! A v1 agent reports no running or idle state. A prompt sent to it opens the turn, and the
//! answer to the prompt, which arrives once the turn's work is done, ends it with the answer's
//! stop reason; a refused prompt ends it as the refusal says. Every notification of a method
//! v1 does not define goes to the profile ([`crate::agent::AgentProfile::vendor_notification`]),
//! and what it reads in one is forwarded as a v2 update. So an agent whose profile reads its
//! vendor session events, which the `initialize` opts into, reports its state with them
//! instead: its turn's idle ends the turn and its session's idle the background work. The
//! answer that follows then changes nothing, but for a cancelled turn, which such an agent may
//! end with no event.
//!
//! An agent whose profile holds prompts answers a prompt only once the session is idle,
//! background work included, so the session loop holds its prompts while one is unanswered;
//! another v1 agent gets every prompt at once.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use agent_client_protocol::v1;
use agent_client_protocol::v1::schema as one;
use agent_client_protocol::v2::schema as two;
use agent_client_protocol::{Agent, Client, ConnectTo, UntypedMessage};

use crate::agent::{AgentKind, for_agent, restart_args};
use crate::connection::{
    Ending, Open, Opening, Shared, ask_permission, forward, forward_vendor, settle_refusal,
};
use crate::protocol::{OpenSession, Opened, Protocol, drive};
use crate::runtime::lock;

mod translate;
use translate::{
    KnownCall, MODE_OPTION, idle_after_refusal, idle_after_response, mode_changed, observe,
    running, translate_config, translate_initialize, translate_permission, translate_prompt,
    translate_servers, with_modes,
};

/// The legacy session modes an agent reported that are shown as the `mode` config option, kept
/// to follow their changes, or `None` when the agent reported none or has a `mode` option of
/// its own.
type FoldedModes = Arc<Mutex<Option<one::SessionModeState>>>;
/// The config the session last reported, to answer a mode change with.
type LastConfig = Arc<Mutex<Vec<two::SessionConfigOption>>>;

/// Takes `update`, if it changes the config, into `config`, the legacy modes folded in as the
/// agent's `mode` option if it has none, and has it carry the whole config. `change` says the
/// update is [`mode_changed`]'s, which carries the folded option alone: it replaces that option
/// in `config`, which holds it since the session opened, and the update then carries `config`
/// with the change, as the core takes every config update for the whole config.
fn track_config(
    config: &Mutex<Vec<two::SessionConfigOption>>,
    folded: &Mutex<Option<one::SessionModeState>>,
    update: &mut two::SessionUpdate,
    change: bool,
) {
    let two::SessionUpdate::ConfigOptionUpdate(update) = update else {
        return;
    };
    let mut config = lock(config);
    let options = std::mem::take(&mut update.config_options);
    if change {
        let replaced = config
            .iter()
            .map(|known| {
                options
                    .iter()
                    .find(|option| option.config_id == known.config_id)
                    .unwrap_or(known)
                    .clone()
            })
            .collect();
        *config = replaced;
    } else {
        *config = with_modes(options, lock(folded).as_ref()).0;
    }
    update.config_options.clone_from(&config);
}

/// The parked responders of a v1 agent's permission requests.
pub(crate) type V1Responder = v1::Responder<one::RequestPermissionResponse>;

/// The client the connector runs for an agent that negotiated ACP v1.
pub(crate) struct V1Client {
    /// The state its handlers and command loop share.
    pub(crate) shared: Arc<Shared<V1Responder>>,
    /// What opening the session needs.
    pub(crate) opening: Arc<Opening>,
    /// The arguments the agent process was started with.
    pub(crate) args: Arc<[String]>,
    /// The agent the backend runs, when it is known before the agent says.
    pub(crate) agent: Option<AgentKind>,
}

impl ConnectTo<Agent> for V1Client {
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
        let folded: FoldedModes = Arc::default();
        let config: LastConfig = Arc::default();
        let (noted_modes, noted_config) = (Arc::clone(&folded), Arc::clone(&config));
        let calls: Arc<Mutex<HashMap<String, KnownCall>>> = Arc::default();
        let (reported_calls, asked_calls) = (Arc::clone(&calls), calls);
        Client
            .v1()
            .on_receive_notification(
                async move |notification: one::SessionNotification, _cx| {
                    let profile = *lock(&notifications.profile);
                    // A mode change of the legacy modes shown as the `mode` option is that
                    // option's change; any other agent's is dropped.
                    let mode_change = match &notification.update {
                        one::SessionUpdate::CurrentModeUpdate(update) => {
                            lock(&noted_modes).as_mut().map(|modes| {
                                let update = mode_changed(modes, &update.current_mode_id);
                                two::UpdateSessionNotification::new(
                                    notification.session_id.0.to_string(),
                                    update,
                                )
                                .meta(notification.meta.clone())
                            })
                        }
                        _ => None,
                    };
                    let changed = mode_change.is_some();
                    let notification = mode_change
                        .or_else(|| observe(&mut lock(&reported_calls), profile, notification));
                    if let Some(mut notification) = notification {
                        track_config(
                            &noted_config,
                            &noted_modes,
                            &mut notification.update,
                            changed,
                        );
                        // A v1 agent serves no widgets, so nothing is followed up.
                        let (gate, reporter) = (&notifications.gate, &notifications.reporter);
                        forward(gate, reporter, profile, notification);
                    }
                    Ok(())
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
                async move |request: one::RequestPermissionRequest, responder: V1Responder, _cx| {
                    let shared = &permission_requests;
                    let request = translate_permission(request, &lock(&asked_calls));
                    let profile = *lock(&shared.profile);
                    let (permissions, reporter) = (&shared.permissions, &shared.reporter);
                    let cwd = &asking.cwd;
                    ask_permission(permissions, reporter, profile, cwd, &request, responder);
                    Ok(())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .connect_with(agent, async |cx: v1::ConnectionTo<Agent>| {
                let initialized = cx
                    .send_request(initialize_request(known))
                    .block_task()
                    .await?;
                let agent = initialized.agent_info.as_ref();
                let profile = for_agent(agent.map(|agent| agent.name.as_str()));
                tracing::debug!(profile = profile.label(), "agent profile");
                *lock(&shared.profile) = profile;
                if let Some(args) =
                    restart_args(profile, opening.setup.role, opening.uninstructed(), &args)
                {
                    opening.end(Ending::Restart(args));
                    return Ok(());
                }
                let takes = takes_system_prompt(&initialized);
                let commands = opening.commands()?;
                let v1 = V1 {
                    cx,
                    shared: Arc::clone(&shared),
                    folded,
                    config,
                };
                let ending = drive(v1, &shared, &opening, commands, profile, &args, takes).await?;
                opening.end(ending);
                Ok(())
            })
            .await
    }
}

/// The v1 `initialize`: the one the connector derives from Partitur's v2 one
/// ([`translate_initialize`]), so that it reuses the connection the v2 one opened instead of
/// starting the agent again. Like the v2 one, it carries the opt-in decided before the agent is
/// known ([`crate::agent::initialize_meta`]).
pub(crate) fn initialize_request(agent: Option<AgentKind>) -> one::InitializeRequest {
    translate_initialize(&crate::protocol::v2::initialize_request(agent))
}

/// Whether the agent that answered `initialize` with `initialized` takes a system prompt in
/// the requests that open a session: it advertises
/// `agentCapabilities.sessionCapabilities.systemPrompt`.
fn takes_system_prompt(initialized: &one::InitializeResponse) -> bool {
    let session = &initialized.agent_capabilities.session_capabilities;
    session.system_prompt.is_some()
}

/// The standard `systemPrompt` that has the agent append `text`, as one text block, to its own
/// instructions.
fn appended(text: String) -> one::SystemPrompt {
    one::SystemPrompt::new(vec![one::ContentBlock::from(text)])
}

/// The request creating a session in `cwd` with `servers`, with `system_prompt` appended to the
/// agent's own when there is one.
fn new_session_request(
    cwd: PathBuf,
    servers: Vec<one::McpServer>,
    system_prompt: Option<String>,
) -> one::NewSessionRequest {
    one::NewSessionRequest::new(cwd)
        .mcp_servers(servers)
        .system_prompt(system_prompt.map(appended))
}

/// The request loading the session `id` in `cwd` with `servers` and `system_prompt`: an agent
/// knows a session's MCP servers and its system prompt only from the request that opens it.
fn load_session_request(
    id: one::SessionId,
    cwd: PathBuf,
    servers: Vec<one::McpServer>,
    system_prompt: Option<String>,
) -> one::LoadSessionRequest {
    one::LoadSessionRequest::new(id, cwd)
        .mcp_servers(servers)
        .system_prompt(system_prompt.map(appended))
}

/// The session's id as a v1 agent knows it.
fn session(id: &two::SessionId) -> one::SessionId {
    one::SessionId::new(id.0.to_string())
}

/// The v1 requests of an open session, over the connection `cx`, translated to and from the
/// v2 values the session loop reads.
#[derive(Clone)]
struct V1 {
    /// The connection to the agent.
    cx: v1::ConnectionTo<Agent>,
    /// The state its handlers and command loop share.
    shared: Arc<Shared<V1Responder>>,
    /// The legacy modes shown as the `mode` option.
    folded: FoldedModes,
    /// The config the session last reported.
    config: LastConfig,
}

/// A change of the session's config sent to the agent.
enum Change {
    /// A `session/set_mode` for the `mode` option of legacy modes, to the mode.
    Mode(
        agent_client_protocol::SentRequest<one::SetSessionModeResponse, agent_client_protocol::V1>,
        one::SessionModeId,
    ),
    /// A `session/set_config_option`.
    Option(
        agent_client_protocol::SentRequest<
            one::SetSessionConfigOptionResponse,
            agent_client_protocol::V1,
        >,
    ),
}

impl Protocol for V1 {
    /// Creates the session with `session/new` or resumes it with `session/load`.
    async fn open(&self, request: OpenSession) -> Result<Opened, agent_client_protocol::Error> {
        let OpenSession {
            open,
            cwd,
            mcp_servers,
            system_prompt,
        } = request;
        let servers = translate_servers(&mcp_servers);
        let (id, config, modes) = match open {
            Open::New => {
                let request = new_session_request(cwd, servers, system_prompt);
                let response = self.cx.send_request(request).block_task().await?;
                (response.session_id, response.config_options, response.modes)
            }
            Open::Load(id) => {
                let id = one::SessionId::new(id.as_str().to_owned());
                let request = load_session_request(id.clone(), cwd, servers, system_prompt);
                let response = self.cx.send_request(request).block_task().await?;
                (id, response.config_options, response.modes)
            }
        };
        let (config, kept) =
            with_modes(translate_config(config.unwrap_or_default()), modes.as_ref());
        // The config first: a mode change arriving between the two finds the folded option in
        // it, or no folded modes at all.
        lock(&self.config).clone_from(&config);
        *lock(&self.folded) = kept;
        Ok(Opened {
            id: two::SessionId::new(id.0.to_string()),
            config,
        })
    }

    /// Asks nothing: no v1 agent serves widgets.
    fn admitted(&self, _id: &two::SessionId) -> Result<(), agent_client_protocol::Error> {
        Ok(())
    }

    /// Sets the option. The `mode` option of legacy modes is set with `session/set_mode`, and
    /// answered with the last config its mode replaced.
    fn set_config(
        &self,
        id: &two::SessionId,
        option: &str,
        value: &str,
    ) -> impl Future<Output = Result<Vec<two::SessionConfigOption>, agent_client_protocol::Error>>
    + Send
    + 'static {
        let (folded, config) = (Arc::clone(&self.folded), Arc::clone(&self.config));
        let change = if option == MODE_OPTION && lock(&folded).is_some() {
            Change::Mode(
                self.cx.send_request(one::SetSessionModeRequest::new(
                    session(id),
                    value.to_owned(),
                )),
                one::SessionModeId::new(value.to_owned()),
            )
        } else {
            Change::Option(
                self.cx
                    .send_request(one::SetSessionConfigOptionRequest::new(
                        session(id),
                        option.to_owned(),
                        one::SessionConfigOptionValue::value_id(value.to_owned()),
                    )),
            )
        };
        async move {
            let answered = match change {
                Change::Mode(request, mode) => {
                    request.block_task().await?;
                    // The modes stay folded once the session opened with them; were they not,
                    // the empty change would leave the config as it is.
                    let unchanged = two::SessionUpdate::ConfigOptionUpdate(
                        two::ConfigOptionUpdate::new(vec![]),
                    );
                    let mut update = lock(&folded)
                        .as_mut()
                        .map_or(unchanged, |modes| mode_changed(modes, &mode));
                    track_config(&config, &folded, &mut update, true);
                    lock(&config).clone()
                }
                Change::Option(request) => {
                    let answer = translate_config(request.block_task().await?.config_options);
                    let (answer, _) = with_modes(answer, lock(&folded).as_ref());
                    lock(&config).clone_from(&answer);
                    answer
                }
            };
            Ok(answered)
        }
    }

    /// Opens the turn and sends `prompt`. Its answer ends the turn and is taken in before the
    /// agent's next message, so the end keeps its place among the session's updates.
    fn prompt(
        &self,
        id: &two::SessionId,
        prompt: Vec<two::ContentBlock>,
        answered: impl FnOnce() -> Result<(), agent_client_protocol::Error> + Send + 'static,
    ) -> Result<(), agent_client_protocol::Error> {
        let (gate, reporter) = (Arc::clone(&self.shared.gate), self.shared.reporter.clone());
        let profile = *lock(&self.shared.profile);
        forward(&gate, &reporter, profile, running(id.clone()));
        let id = id.clone();
        self.cx
            .send_request(one::PromptRequest::new(
                session(&id),
                translate_prompt(prompt),
            ))
            .on_receiving_result(async move |answer| {
                match answer {
                    Ok(answer) => {
                        forward(
                            &gate,
                            &reporter,
                            profile,
                            idle_after_response(id, answer.stop_reason),
                        );
                    }
                    Err(error) => {
                        settle_refusal(&gate, &reporter, &error);
                        forward(&gate, &reporter, profile, idle_after_refusal(id));
                    }
                }
                answered()
            })
    }

    fn cancel(&self, id: &two::SessionId) -> Result<(), agent_client_protocol::Error> {
        self.cx
            .send_notification(one::CancelNotification::new(session(id)))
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
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use agent_client_protocol::schema::ProtocolVersion;

    use super::*;

    #[test]
    fn every_v1_session_is_opened_with_the_tool_server() {
        let tools = partitur_core::ToolEndpoint {
            url: "http://127.0.0.1:4711/session".to_owned(),
            token: "abc".to_owned(),
        };
        let in_url = crate::protocol::mcp_servers(&tools, crate::agent::TokenPlace::Url);
        assert_eq!(
            translate_servers(&in_url),
            [one::McpServer::Http(one::McpServerHttp::new(
                "partitur",
                "http://127.0.0.1:4711/session/abc"
            ))]
        );
        let in_header = crate::protocol::mcp_servers(&tools, crate::agent::TokenPlace::Header);
        assert_eq!(
            translate_servers(&in_header),
            [one::McpServer::Http(
                one::McpServerHttp::new("partitur", "http://127.0.0.1:4711/session")
                    .headers(vec![one::HttpHeader::new("Authorization", "Bearer abc")])
            )]
        );
    }

    #[test]
    fn both_opening_requests_carry_the_system_prompt_as_one_appended_text() {
        let cwd = PathBuf::from("/work");
        let text = || Some("the session's text".to_owned());
        let new = new_session_request(cwd.clone(), Vec::new(), text());
        let load =
            load_session_request(one::SessionId::new("b-1"), cwd.clone(), Vec::new(), text());
        let expected = serde_json::json!({
            "mode": "append",
            "content": [{"type": "text", "text": "the session's text"}],
        });
        assert_eq!(
            serde_json::to_value(&new).unwrap()["systemPrompt"],
            expected
        );
        let load = serde_json::to_value(&load).unwrap();
        assert_eq!(load["systemPrompt"], expected);
        assert_eq!(load["sessionId"], "b-1");
        // Without a text the requests carry no system prompt at all.
        let new = new_session_request(cwd.clone(), Vec::new(), None);
        let load = load_session_request(one::SessionId::new("b-1"), cwd, Vec::new(), None);
        assert_eq!((new.system_prompt, load.system_prompt), (None, None));
    }

    #[test]
    fn an_agent_takes_a_system_prompt_when_it_advertises_one() {
        let answer = |session: Option<one::SessionCapabilities>| {
            let answer = one::InitializeResponse::new(ProtocolVersion::V1);
            match session {
                Some(session) => answer.agent_capabilities(
                    one::AgentCapabilities::new().session_capabilities(session),
                ),
                None => answer,
            }
        };
        let advertised = one::SessionCapabilities::new()
            .system_prompt(one::SessionSystemPromptCapabilities::new());
        assert!(takes_system_prompt(&answer(Some(advertised))));
        assert!(!takes_system_prompt(&answer(Some(
            one::SessionCapabilities::new()
        ))));
        assert!(!takes_system_prompt(&answer(None)));
    }

    #[test]
    fn a_servers_headers_are_translated_and_other_servers_dropped() {
        let header = two::HttpHeader::new("Authorization", "Bearer t");
        let http = two::McpServerHttp::new("web", "http://x").headers(vec![header]);
        let stdio = two::McpServerStdio::new("local", "/bin/server");
        let translated =
            translate_servers(&[two::McpServer::Http(http), two::McpServer::Stdio(stdio)]);
        let wire = serde_json::to_value(translated).unwrap();
        assert_eq!(
            wire,
            serde_json::json!([
                {
                    "type": "http",
                    "name": "web",
                    "url": "http://x",
                    "headers": [{"name": "Authorization", "value": "Bearer t"}],
                },
            ])
        );
    }

    #[test]
    fn the_v1_initialize_matches_what_the_connector_derives_from_the_v2_one() {
        let wire = serde_json::to_value(initialize_request(None)).unwrap();
        assert_eq!(wire["protocolVersion"], serde_json::json!(1));
        assert_eq!(
            wire["clientInfo"],
            serde_json::json!({"name": "partitur", "version": env!("CARGO_PKG_VERSION")})
        );
        assert_eq!(
            wire["clientCapabilities"]["session"],
            serde_json::json!({"configOptions": {"boolean": {}}})
        );
    }

    #[test]
    fn the_opt_in_is_sent_on_every_initialize() {
        let mut v2 = crate::protocol::v2::initialize_request(None);
        assert_eq!(v2.capabilities.meta, Some(crate::agent::copilot::opt_in()));
        assert_eq!(
            initialize_request(None).client_capabilities.meta,
            Some(crate::agent::copilot::opt_in())
        );
        // Apart from the opt-in and the version, the v2 initialize is the default one.
        v2.capabilities = two::ClientCapabilities::new();
        assert_eq!(
            v2,
            two::InitializeRequest::new(
                ProtocolVersion::V2,
                two::Implementation::new("partitur", env!("CARGO_PKG_VERSION")),
            )
        );
    }
}
