//! A scripted ACP v1 agent in the manner of Google's coding agents, speaking ACP over stdio, for
//! the backend's integration tests.
//!
//! The `gemini-` scripts follow Gemini CLI's (`gemini --acp`) traffic as its source reads: it
//! answers a v2 `initialize` with protocol version 1, the agent name `gemini-cli` and Gemini
//! CLI's three ways to log in, has no `state_update`, offers its approval modes as the legacy
//! session `modes` rather than as config options, and answers a prompt only once the turn's
//! work is done, with the turn's stop reason.
//!
//! The first argument picks the script:
//!
//! - `gemini-asks`: on start the script appends a line `GEMINI_CLI_SYSTEM_SETTINGS_PATH <path>`
//!   with the value of that variable (empty when unset) and a line `GEMINI_SETTINGS <json>`
//!   with the content of the file it names, as one line of JSON (`null` when it cannot be read
//!   as JSON), to the file `PARTITUR_FAKE_LOG` names. `session/new` answers with the id `gm-1`,
//!   no config options and the `modes` `default`, `autoEdit` and `yolo`, current `default`,
//!   and is logged as `session/new`, then `opened in <mode>` with the current mode.
//!   `session/set_mode` is logged as `session/set_mode <mode>`; it accepts `default` and
//!   `autoEdit`, refuses `yolo` with an internal error `YOLO mode is disabled`, as Gemini CLI
//!   does once `security.disableYoloMode` is on, and any other mode with an invalid-params
//!   error. A prompt sends the message chunk `[MODE_UPDATE] default`, the thought chunk
//!   `[Retry 1/3] fetch failed. Retrying in 5s...`, a pending tool call `t1` of kind `other`
//!   titled `show_svg({"svg":"<svg/>"})`, as Gemini CLI titles a call of an MCP tool, then
//!   completes it with the text `ok` and answers `end_turn`.
//! - `gemini-autoedit`: as `gemini-asks`, but its sessions start in `autoEdit`, so a client
//!   must switch them to `default` to have them ask.
//! - `gemini-switches`: as `gemini-asks`, but every accepted `session/set_mode` sends a
//!   `current_mode_update` naming the new mode before its answer, and a prompt sends a
//!   `config_option_update` with the option `model` (`gemini-2.5-pro`, `gemini-2.5-flash`;
//!   current `gemini-2.5-pro`), then a `current_mode_update` to `autoEdit`, and answers
//!   `end_turn`.
//! - `gemini-permits`: as `gemini-asks`, but a prompt sends the pending call `t1` titled
//!   `show_svg({"svg":"<svg/>"})` of kind `other`, then asks `session/request_permission` about
//!   it with that title and kind and the options `proceed_once` and `cancel` (approximate ids).
//!   Whatever the answer, the call then completes with the answer's outcome as JSON text, and
//!   the prompt is answered `end_turn`.
//!
//! The `antigravity-` scripts follow Antigravity CLI's (`agy acp`) traffic as its documentation
//! suggests; nothing here was checked against the real agent:
//!
//! - `antigravity-asks`: answers a v2 `initialize` with protocol version 1 and the agent name
//!   `Antigravity ACP Server`. On start the script appends a line `ARGS <json>` with its
//!   arguments but the script's name, as a JSON array, to the file `PARTITUR_FAKE_LOG` names.
//!   `session/new` and `session/load` answer with the id `gm-1` and the config options `model`
//!   and `thinking` only, no `modes`. A prompt sends a pending tool call `t1` of kind `other`
//!   titled `mcp_partitur_show_svg`, completes it with the text `ok` and answers `end_turn`.
//!
//! Every script exits once its client closes stdin. When `PARTITUR_FAKE_LOG` names a file, every
//! script appends a line `ARGS <json>` on start, as `antigravity-asks` does, and the method of
//! each request it receives, one per line. After `session/new` and `session/load` it appends
//! the request's standard `systemPrompt`, when it carries one, as `systemPrompt`, its mode and
//! the texts of its content blocks as a JSON array, and after `session/prompt` a line
//! `PROMPT_BLOCKS <json>`, the prompt's content blocks as a JSON array, so a test sees where a
//! session's text arrived. When `PARTITUR_FAKE_AGENT_NAME` is set, its value is the agent's
//! name in the `initialize` answer. No script advertises that it takes a system prompt
//! (`agentCapabilities.sessionCapabilities.systemPrompt`), as neither agent does, unless
//! `PARTITUR_FAKE_SYSTEM_PROMPT` is `on`.

use std::error::Error;
use std::sync::{Arc, Mutex, PoisonError};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema::{
    AgentCapabilities, AuthMethod, AuthMethodAgent, ConfigOptionUpdate, ContentBlock, ContentChunk,
    CurrentModeUpdate, Implementation, InitializeRequest, InitializeResponse, LoadSessionRequest,
    LoadSessionResponse, NewSessionRequest, NewSessionResponse, PermissionOption,
    PermissionOptionKind, PromptRequest, PromptResponse, RequestPermissionRequest,
    SessionCapabilities, SessionConfigOption, SessionConfigOptionCategory,
    SessionConfigSelectOption, SessionId, SessionMode, SessionModeState, SessionNotification,
    SessionSystemPromptCapabilities, SessionUpdate, SetSessionModeRequest, SetSessionModeResponse,
    StopReason, ToolCall, ToolCallContent, ToolCallStatus, ToolCallUpdate, ToolCallUpdateFields,
    ToolKind,
};
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{Agent, Client};
use serde_json::Value;

#[path = "fake/common.rs"]
mod common;

use common::{
    advertises_system_prompt, agent_name, invalid_params, log_method, log_system_prompt, stdio,
};

/// The id every created session gets.
const SESSION_ID: &str = "gm-1";
/// The tool call every turn makes.
const TOOL_CALL: &str = "t1";
/// Its title: a call of Partitur's `show_svg` as Gemini CLI titles an MCP tool's call.
const DRAWING: &str = r#"show_svg({"svg":"<svg/>"})"#;
/// The option of a permission request that allows the call once (approximate: Gemini CLI's
/// own option ids were not read from its source).
const PROCEED: &str = "proceed_once";
/// The variable naming the file Gemini CLI reads as its system settings.
const SETTINGS_VAR: &str = "GEMINI_CLI_SYSTEM_SETTINGS_PATH";
/// The line prefix the content of that file is logged with.
const SETTINGS_LINE: &str = "GEMINI_SETTINGS";
/// Gemini CLI's approval modes, as its `session/new` answer lists them.
const GEMINI_MODES: [(&str, &str); 3] = [
    ("default", "Default"),
    ("autoEdit", "Auto Edit"),
    ("yolo", "YOLO"),
];
/// The mode Gemini CLI refuses once `security.disableYoloMode` is on.
const YOLO: &str = "yolo";
/// What every script logs its arguments after.
const ARGS_LINE: &str = "ARGS ";
/// What it logs a prompt's content blocks after.
const PROMPT_BLOCKS_LINE: &str = "PROMPT_BLOCKS ";
/// The title of its call of Partitur's `show_svg`, as an MCP tool's call is titled by it.
const ANTIGRAVITY_DRAWING: &str = "mcp_partitur_show_svg";
/// The models of the `gemini-switches` script's `model` option, the first one current.
const GEMINI_MODELS: [&str; 2] = ["gemini-2.5-pro", "gemini-2.5-flash"];

/// What the agent does, chosen by its first argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Script {
    GeminiAsks,
    GeminiAutoedit,
    GeminiSwitches,
    GeminiPermits,
    AntigravityAsks,
}

impl Script {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "gemini-asks" => Some(Self::GeminiAsks),
            "gemini-autoedit" => Some(Self::GeminiAutoedit),
            "gemini-switches" => Some(Self::GeminiSwitches),
            "gemini-permits" => Some(Self::GeminiPermits),
            "antigravity-asks" => Some(Self::AntigravityAsks),
            _ => None,
        }
    }

    /// The agent's name and version in its `initialize` answer.
    fn identity(self) -> (&'static str, &'static str) {
        match self {
            Self::GeminiAsks
            | Self::GeminiAutoedit
            | Self::GeminiSwitches
            | Self::GeminiPermits => ("gemini-cli", "0.20.0"),
            Self::AntigravityAsks => ("Antigravity ACP Server", "1.0.0"),
        }
    }

    /// Whether the script is one of Antigravity CLI's.
    fn is_antigravity(self) -> bool {
        self == Self::AntigravityAsks
    }

    /// The mode a session starts in.
    fn opening_mode(self) -> &'static str {
        match self {
            Self::GeminiAutoedit => "autoEdit",
            Self::GeminiAsks
            | Self::GeminiSwitches
            | Self::GeminiPermits
            | Self::AntigravityAsks => "default",
        }
    }
}

type Result<T = ()> = std::result::Result<T, agent_client_protocol::Error>;

/// The session's current mode, shared by the handlers.
type Mode = Arc<Mutex<String>>;

#[tokio::main]
async fn main() -> std::result::Result<(), Box<dyn Error>> {
    let name = std::env::args().nth(1).unwrap_or_default();
    let script = Script::parse(&name).ok_or_else(|| format!("unknown script {name:?}"))?;
    let args: Vec<String> = std::env::args().skip(2).collect();
    log_method(&format!("{ARGS_LINE}{}", serde_json::json!(args)));
    if !script.is_antigravity() {
        log_settings();
    }
    let (name, version) = script.identity();
    let mode: Mode = Arc::new(Mutex::new(script.opening_mode().to_owned()));
    let (created, changed, prompted) = (Arc::clone(&mode), Arc::clone(&mode), mode);
    Agent
        .v1()
        .name("fake-google")
        .on_receive_request(
            async move |_request: InitializeRequest,
                        responder: Responder<InitializeResponse>,
                        _cx| {
                log_method("initialize");
                responder.respond(
                    InitializeResponse::new(ProtocolVersion::V1)
                        .agent_capabilities(capabilities())
                        .auth_methods(gemini_auth_methods())
                        .agent_info(Implementation::new(agent_name(name), version)),
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: NewSessionRequest,
                        responder: Responder<NewSessionResponse>,
                        _cx| {
                log_method("session/new");
                log_system_prompt(request.system_prompt.as_ref());
                if script.is_antigravity() {
                    return responder.respond(
                        NewSessionResponse::new(SESSION_ID).config_options(antigravity_config()),
                    );
                }
                let modes = modes(&created);
                log_method(&format!("opened in {}", modes.current_mode_id));
                responder.respond(NewSessionResponse::new(SESSION_ID).modes(modes))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: LoadSessionRequest,
                        responder: Responder<LoadSessionResponse>,
                        _cx| {
                log_method("session/load");
                log_system_prompt(request.system_prompt.as_ref());
                responder.respond(LoadSessionResponse::new().config_options(antigravity_config()))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: SetSessionModeRequest,
                        responder: Responder<SetSessionModeResponse>,
                        cx: ConnectionTo<Client>| {
                log_method(&format!("session/set_mode {}", request.mode_id));
                let answer = set_mode(&changed, &request);
                if answer.is_ok() && script == Script::GeminiSwitches {
                    let update =
                        SessionUpdate::CurrentModeUpdate(CurrentModeUpdate::new(request.mode_id));
                    notify(&cx, &request.session_id, update)?;
                }
                responder.respond_with_result(answer)
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: PromptRequest,
                        responder: Responder<PromptResponse>,
                        cx: ConnectionTo<Client>| {
                log_method("session/prompt");
                let blocks = serde_json::json!(request.prompt);
                log_method(&format!("{PROMPT_BLOCKS_LINE}{blocks}"));
                let session = request.session_id;
                if script == Script::GeminiPermits {
                    // Waiting for the answer would block the dispatch of that very answer.
                    return cx.spawn(ask_then_answer(cx.clone(), session, responder));
                }
                prompt(&cx, script, &prompted, &session)?;
                responder.respond(PromptResponse::new(StopReason::EndTurn))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(stdio()?, async |cx: ConnectionTo<Client>| {
            cx.incoming_closed().await;
            Ok(())
        })
        .await?;
    Ok(())
}

/// What the agent says it can do: it loads sessions, and it takes a system prompt in the
/// requests that open one only when `PARTITUR_FAKE_SYSTEM_PROMPT` is `on`.
fn capabilities() -> AgentCapabilities {
    let capabilities = AgentCapabilities::new().load_session(true);
    if advertises_system_prompt(false) {
        let session =
            SessionCapabilities::new().system_prompt(SessionSystemPromptCapabilities::new());
        capabilities.session_capabilities(session)
    } else {
        capabilities
    }
}

/// Logs the settings file [`SETTINGS_VAR`] names, and its content as one line of JSON.
fn log_settings() {
    let path = std::env::var(SETTINGS_VAR).unwrap_or_default();
    log_method(&format!("{SETTINGS_VAR} {path}"));
    let content = std::fs::read_to_string(&path)
        .ok()
        .and_then(|content| serde_json::from_str::<Value>(&content).ok())
        .unwrap_or_default();
    log_method(&format!("{SETTINGS_LINE} {content}"));
}

/// Gemini CLI's ways to log in, as its `initialize` answer lists them; approximate, written
/// from memory rather than read from Gemini CLI's source.
fn gemini_auth_methods() -> Vec<AuthMethod> {
    vec![
        AuthMethod::Agent(AuthMethodAgent::new("oauth-personal", "Log in with Google")),
        AuthMethod::Agent(
            AuthMethodAgent::new("gemini-api-key", "Use Gemini API key").description(
                "Requires setting the `GEMINI_API_KEY` environment variable".to_owned(),
            ),
        ),
        AuthMethod::Agent(AuthMethodAgent::new("vertex-ai", "Vertex AI")),
    ]
}

/// The config options of the fake Antigravity CLI's sessions: the model and the thinking
/// effort, and no mode.
fn antigravity_config() -> Vec<SessionConfigOption> {
    let select = |id: &'static str, name: &'static str, values: [&'static str; 2]| {
        SessionConfigOption::select(
            id,
            name,
            values[0],
            values
                .iter()
                .map(|value| SessionConfigSelectOption::new(*value, *value))
                .collect::<Vec<_>>(),
        )
    };
    vec![
        select("model", "Model", ["gemini-3-pro", "gemini-3-flash"])
            .category(SessionConfigOptionCategory::Model),
        select("thinking", "Thinking", ["high", "low"])
            .category(SessionConfigOptionCategory::ThoughtLevel),
    ]
}

/// The session's modes, at the current one `mode` holds.
fn modes(mode: &Mode) -> SessionModeState {
    let current = mode.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let available = GEMINI_MODES
        .iter()
        .map(|(id, name)| SessionMode::new(*id, *name))
        .collect();
    SessionModeState::new(current, available)
}

/// Answers `session/set_mode`, changing `mode`.
///
/// # Errors
///
/// Returns an internal error for [`YOLO`] and an invalid-params error for a mode not offered.
fn set_mode(mode: &Mode, request: &SetSessionModeRequest) -> Result<SetSessionModeResponse> {
    let chosen = &*request.mode_id.0;
    if chosen == YOLO {
        return Err(agent_client_protocol::Error::internal_error().data("YOLO mode is disabled"));
    }
    if !GEMINI_MODES.iter().any(|(id, _)| *id == chosen) {
        return Err(invalid_params(format!("no mode {chosen}")));
    }
    chosen.clone_into(&mut mode.lock().unwrap_or_else(PoisonError::into_inner));
    Ok(SetSessionModeResponse::new())
}

/// Sends the updates of one turn as the script says.
fn prompt(cx: &ConnectionTo<Client>, script: Script, mode: &Mode, session: &SessionId) -> Result {
    match script {
        Script::GeminiSwitches => {
            let model = SessionConfigOption::select(
                "model",
                "Model",
                GEMINI_MODELS[0],
                GEMINI_MODELS
                    .iter()
                    .map(|model| SessionConfigSelectOption::new(*model, *model))
                    .collect::<Vec<_>>(),
            )
            .category(SessionConfigOptionCategory::Model);
            let update = SessionUpdate::ConfigOptionUpdate(ConfigOptionUpdate::new(vec![model]));
            notify(cx, session, update)?;
            "autoEdit".clone_into(&mut mode.lock().unwrap_or_else(PoisonError::into_inner));
            let update = CurrentModeUpdate::new("autoEdit");
            notify(cx, session, SessionUpdate::CurrentModeUpdate(update))
        }
        Script::GeminiAsks
        | Script::GeminiAutoedit
        | Script::GeminiPermits
        | Script::AntigravityAsks => {
            let title = if script.is_antigravity() {
                ANTIGRAVITY_DRAWING
            } else {
                DRAWING
            };
            let call = ToolCall::new(TOOL_CALL, title)
                .kind(ToolKind::Other)
                .status(ToolCallStatus::Pending);
            let fields = ToolCallUpdateFields::new()
                .status(ToolCallStatus::Completed)
                .content(vec![ToolCallContent::from("ok".to_owned())]);
            let turn = [
                SessionUpdate::AgentMessageChunk(chunk("[MODE_UPDATE] default")),
                SessionUpdate::AgentThoughtChunk(chunk(
                    "[Retry 1/3] fetch failed. Retrying in 5s...",
                )),
                SessionUpdate::ToolCall(call),
                SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(TOOL_CALL, fields)),
            ];
            // Gemini CLI's own bookkeeping and retry messages are not Antigravity CLI's.
            let skipped = if script.is_antigravity() { 2 } else { 0 };
            turn.into_iter()
                .skip(skipped)
                .try_for_each(|update| notify(cx, session, update))
        }
    }
}

/// The `gemini-permits` turn: a call of kind `other` titled as one of Partitur's tools, and a
/// permission request about it, as Gemini CLI asks about an MCP tool's call; the call then
/// completes with the answer's outcome.
async fn ask_then_answer(
    cx: ConnectionTo<Client>,
    session: SessionId,
    responder: Responder<PromptResponse>,
) -> Result {
    let call = ToolCall::new(TOOL_CALL, DRAWING)
        .kind(ToolKind::Other)
        .status(ToolCallStatus::Pending);
    notify(&cx, &session, SessionUpdate::ToolCall(call))?;
    let asked = ToolCallUpdate::new(
        TOOL_CALL,
        ToolCallUpdateFields::new()
            .title(DRAWING.to_owned())
            .kind(ToolKind::Other),
    );
    let options = vec![
        PermissionOption::new(PROCEED, "Allow once", PermissionOptionKind::AllowOnce),
        PermissionOption::new("cancel", "Reject", PermissionOptionKind::RejectOnce),
    ];
    let request = RequestPermissionRequest::new(session.clone(), asked, options);
    let answer = cx.send_request(request).block_task().await?;
    // The call completes whatever the answer, reporting it, so a test sees what was chosen.
    let output = serde_json::to_string(&answer.outcome).unwrap_or_default();
    let fields = ToolCallUpdateFields::new()
        .status(ToolCallStatus::Completed)
        .content(vec![ToolCallContent::from(output)]);
    let update = SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(TOOL_CALL, fields));
    notify(&cx, &session, update)?;
    responder.respond(PromptResponse::new(StopReason::EndTurn))
}

fn notify(cx: &ConnectionTo<Client>, session: &SessionId, update: SessionUpdate) -> Result {
    cx.send_notification(SessionNotification::new(session.clone(), update))
}

fn chunk(text: &str) -> ContentChunk {
    ContentChunk::new(ContentBlock::from(text))
}

#[cfg(test)]
mod tests {
    use super::Script;

    #[test]
    fn every_script_is_chosen_by_its_name_and_nothing_else_is() {
        let scripts = [
            ("gemini-asks", Script::GeminiAsks),
            ("gemini-autoedit", Script::GeminiAutoedit),
            ("gemini-switches", Script::GeminiSwitches),
            ("gemini-permits", Script::GeminiPermits),
            ("antigravity-asks", Script::AntigravityAsks),
        ];
        for (name, script) in scripts {
            assert_eq!(Script::parse(name), Some(script), "{name}");
        }
        assert_eq!(Script::parse("unknown"), None);
    }
}
