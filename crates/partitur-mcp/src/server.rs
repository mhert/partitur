//! The MCP tool server that every session calls over streamable HTTP.
//!
//! Every request first passes the [`guard`](crate::guard): it must name the server's own
//! address as its `Host` (else `403`), have no `Origin` (else `403`) and carry the token of the
//! session its path names (else `401` with `WWW-Authenticate: Bearer`), whatever its method
//! and whether or not its path is one the server serves. The token comes in an
//! `Authorization: Bearer` header or as one more, last segment of the session's URL.
//!
//! Every session has its own URL, `{base}/{session}`; an orchestrator session uses
//! `{base}/{session}/orchestrator` and a child session `{base}/{session}/child`. The agent's
//! MCP client POSTs JSON-RPC 2.0 messages there and receives plain JSON answers; the server
//! offers no event stream, so a `GET` is refused with `405`. Every URL lists and serves the
//! workflow reporting tools of [`workflow::tools`], whose calls [`workflow::parse`] reads, and
//! the tools of core's tool catalog offered to its role (`tools::offered`): the peer tools,
//! `list_sessions` and `read_session` on every URL and `propose_session` on the plain URL
//! alone, then a title tool, `rename_session` on the plain and the orchestrator URL, with a
//! `session_id` only an orchestrator may pass, and `propose_title` on the child URL, then `request_review` and `report_workspace` on the plain and the child URL, and the
//! `show_svg` and `show_html` drawing tools, `show_image` and the `ask_user` tool last. `show_html` is
//! listed and served only once the server's [`HtmlOffer`] is enabled, that is, while a widget
//! engine runs; before that a call of it is an error result, `HTML cannot be shown here`. Only the orchestrator URL also lists and serves
//! the orchestration tools, before the workflow tools, and the run-level workflow tools. The
//! descriptions of `propose_session`, `propose_children` and `configure_children` end with the
//! session's note from the server's [`ToolNotes`], which names the backends and models its
//! project allows a proposal to suggest, when it has one. An orchestration tool's entry carries
//! `"_meta": { "anthropic/alwaysLoad": true }`, so that Claude Code loads it with the session;
//! no other entry has a `_meta`. A call of a tool the
//! URL does not list is an unknown tool, a JSON-RPC error. The server holds no tool of its own:
//! what it lists is core's `tools::listing`, entry by entry, and every call is read by core's
//! `tools::parse` or
//! `workflow::parse`, once the session's token is taken out of its arguments, so that a token an
//! agent writes into a call goes no further. A call whose answer depends on it alone
//! ([`PartiturTool::fixed_answer`]: a workflow report and `ask_user`) is answered here: one that
//! is accepted is sent on as a [`BackendEvent::ToolReported`] first, on the channel of the
//! backend's events, so it arrives before the end of its turn, and a refused one is only
//! answered. Every other call is parsed, sent on as a [`ToolCall`] and
//! answered through its reply, or with an error result when no answer arrives in time. A
//! body is read up to a limit that fits the largest drawing at its worst JSON escaping, so a
//! drawing over its own limit still reaches the core and gets its answer, not a `413`.
//!
//! What cannot be answered with a result is answered with a JSON-RPC error envelope
//! ([`RpcError`]): a body that is no JSON with `-32700` and one that is no JSON-RPC 2.0
//! request with `-32600`, both under the status `400`, a method the server does not offer with
//! `-32601` and a tool it does not offer the session with `-32602`. `initialize` answers with
//! the client's protocol version when it is one of [`PROTOCOL_VERSIONS`] and with the newest
//! of them otherwise, and with the tool guide of the URL's role (core's `tool_guide`) as the
//! server's `instructions`: the text that tells a session when to use Partitur's tools.
//! [`limited`] bounds how many requests are answered at once.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, Json, Path, Request, State};
use axum::http::{HeaderName, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use futures::channel::mpsc::UnboundedSender;
use partitur_core::tools as catalog;
use partitur_core::tools::ListedTool;
use partitur_core::workflow;
use partitur_core::{
    BackendEvent, HtmlOffer, MAX_DRAWING_BYTES, PartiturTool, SessionId, TOOL_SERVER, ToolAnswer,
    ToolCall, ToolEndpoint, ToolName, ToolNotes, ToolRole, tool_guide,
};
use serde_json::{Value, json};
use thiserror::Error;
use tower::limit::GlobalConcurrencyLimitLayer;

use crate::guard::{self, Refusal};
use crate::reply::OneshotReply;
use crate::tokens::Tokens;

/// The only JSON-RPC version the server speaks.
const JSON_RPC_VERSION: &str = "2.0";

/// The MCP protocol versions the server speaks, the newest first. It serves tools over plain
/// POSTs, which every one of them describes the same way.
const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
/// The version a client that asks for none of [`PROTOCOL_VERSIONS`] is answered with: the
/// newest.
const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";

/// The key under a listed tool's `_meta` that makes Claude Code load the tool with the session.
/// Without it Claude Code shows its model only the tool's name until the tool is looked up.
/// Other agents ignore the key and load every tool anyway.
const ALWAYS_LOAD: &str = "anthropic/alwaysLoad";

/// Why a message is answered with a JSON-RPC error instead of a result. The display text is
/// the error's message.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
enum RpcError {
    /// The body is no JSON.
    #[error("parse error")]
    Parse,
    /// The body is JSON but no JSON-RPC 2.0 request or notification.
    #[error("invalid request")]
    InvalidRequest,
    /// The server does not offer the method.
    #[error("method not found")]
    MethodNotFound,
    /// The session is offered no tool of this name.
    #[error("unknown tool {0}")]
    UnknownTool(String),
}

impl RpcError {
    /// The error's JSON-RPC code.
    const fn code(&self) -> i64 {
        match self {
            Self::Parse => -32700,
            Self::InvalidRequest => -32600,
            Self::MethodNotFound => -32601,
            Self::UnknownTool(_) => -32602,
        }
    }

    /// The HTTP status the error is sent under: `400` for a body that was no request at all,
    /// `200` for a request that was understood and refused.
    const fn status(&self) -> StatusCode {
        match self {
            Self::Parse | Self::InvalidRequest => StatusCode::BAD_REQUEST,
            Self::MethodNotFound | Self::UnknownTool(_) => StatusCode::OK,
        }
    }

    /// The error's envelope as the answer to the request `id`, which is `null` when the
    /// request had none that could be read.
    fn response(&self, id: &Value) -> Response {
        let envelope = json!({
            "jsonrpc": JSON_RPC_VERSION,
            "id": id,
            "error": { "code": self.code(), "message": self.to_string() },
        });
        (self.status(), Json(envelope)).into_response()
    }
}

/// Why a tool call reached no tool.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Refused {
    /// The session is offered no tool of that name: a protocol error.
    Unknown,
    /// The tool is offered but cannot take this call: this is its error result text.
    Unusable(String),
}

/// The error result of a call that was not answered within the answer timeout.
const ANSWER_TIMED_OUT: &str = "Partitur did not answer the tool call in time";

/// The largest JSON-RPC body the server reads, in bytes; a larger one is refused with `413`.
///
/// It fits a drawing of [`MAX_DRAWING_BYTES`] at its worst escaping, every byte a control
/// character JSON writes as six (`\u0001`), plus 64 KiB for the message around it, so that
/// every drawing reaches the core, which refuses one over the limit with its own answer.
const MAX_BODY_BYTES: usize = 6 * MAX_DRAWING_BYTES + 64 * 1024;

/// The error result of a `show_html` call while no widget engine runs.
const HTML_UNAVAILABLE: &str = "HTML cannot be shown here";

/// What every request handler shares.
#[derive(Debug, Clone)]
struct Server {
    reports: UnboundedSender<BackendEvent>,
    calls: UnboundedSender<ToolCall>,
    answer_timeout: Duration,
    html: HtmlOffer,
    notes: ToolNotes,
    tokens: Tokens,
    /// The server's own address, `127.0.0.1:<port>`, as a request's `Host` names it.
    host: String,
}

/// The scheme a refused caller is told to authenticate with.
const BEARER_CHALLENGE: &str = "Bearer";

/// Builds the tool server: `POST /{session}` takes the JSON-RPC messages of one plain
/// session, `POST /{session}/orchestrator` those of an orchestrator and
/// `POST /{session}/child` those of a child, `GET` on any of them is
/// refused with `405` and every other path is `404`. A tool with a fixed answer is sent on
/// `reports` and answered at once; every other tool call is sent on `calls` and
/// waits `answer_timeout` for its answer. `show_html` is listed and served only once `html` is
/// enabled. A session's note in `notes` follows the descriptions of its proposal tools. A body
/// over [`MAX_BODY_BYTES`] is refused with `413`.
///
/// Each of the three URLs is also served with one more segment, the session's token in
/// `tokens`; any other last segment is `404`. Before all of that, every request passes the
/// guard of the server that serves as `host`.
pub(crate) fn router(
    reports: UnboundedSender<BackendEvent>,
    calls: UnboundedSender<ToolCall>,
    answer_timeout: Duration,
    html: HtmlOffer,
    notes: ToolNotes,
    tokens: Tokens,
    host: String,
) -> Router {
    let server = Server {
        reports,
        calls,
        answer_timeout,
        html,
        notes,
        tokens,
        host,
    };
    Router::new()
        .route("/{session}", post(handle_plain))
        .route("/{session}/orchestrator", post(handle_orchestrator))
        .route("/{session}/child", post(handle_child))
        .route("/{session}/{token}", post(handle_plain_with_token))
        .route(
            "/{session}/orchestrator/{token}",
            post(handle_orchestrator_with_token),
        )
        .route("/{session}/child/{token}", post(handle_child_with_token))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(middleware::from_fn_with_state(server.clone(), guarded))
        .with_state(server)
}

/// Lets `request` on only when the [guard](guard::check) lets it through, and answers it with
/// the refusal's status otherwise. A header that is there but is no text counts as there, with
/// an empty value.
async fn guarded(State(server): State<Server>, request: Request, next: Next) -> Response {
    let checked = {
        let header_of = |name: HeaderName| {
            request
                .headers()
                .get(name)
                .map(|value| value.to_str().unwrap_or_default())
        };
        guard::check(
            &server.host,
            &server.tokens,
            request.uri().path(),
            header_of(header::HOST),
            header_of(header::ORIGIN),
            header_of(header::AUTHORIZATION),
        )
    };
    match checked {
        Ok(()) => next.run(request).await,
        Err(Refusal::ForeignHost | Refusal::FromBrowser) => StatusCode::FORBIDDEN.into_response(),
        Err(Refusal::NoToken) => (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, BEARER_CHALLENGE)],
        )
            .into_response(),
    }
}

/// Answers one JSON-RPC message posted for the plain session `session`.
async fn handle_plain(
    State(server): State<Server>,
    Path(session): Path<String>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    handle(&server, &session, body, ToolRole::Plain).await
}

/// Answers one JSON-RPC message posted for the orchestrator session `session`.
async fn handle_orchestrator(
    State(server): State<Server>,
    Path(session): Path<String>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    handle(&server, &session, body, ToolRole::Orchestrator).await
}

/// Answers one JSON-RPC message posted for the child session `session`.
async fn handle_child(
    State(server): State<Server>,
    Path(session): Path<String>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    handle(&server, &session, body, ToolRole::Child).await
}

/// Answers one JSON-RPC message posted to the plain URL of `session` that ends with `token`.
async fn handle_plain_with_token(
    State(server): State<Server>,
    Path((session, token)): Path<(String, String)>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    handle_with_token(&server, &session, &token, body, ToolRole::Plain).await
}

/// Answers one JSON-RPC message posted to the orchestrator URL of `session` that ends with
/// `token`.
async fn handle_orchestrator_with_token(
    State(server): State<Server>,
    Path((session, token)): Path<(String, String)>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    handle_with_token(&server, &session, &token, body, ToolRole::Orchestrator).await
}

/// Answers one JSON-RPC message posted to the child URL of `session` that ends with `token`.
async fn handle_child_with_token(
    State(server): State<Server>,
    Path((session, token)): Path<(String, String)>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    handle_with_token(&server, &session, &token, body, ToolRole::Child).await
}

/// Answers one JSON-RPC message posted to a URL of `session` that ends with `token`: as
/// [`handle`] does when that is the session's token, and with `404` for any other last
/// segment, which the guard let through because the request's header carried the token.
async fn handle_with_token(
    server: &Server,
    session: &str,
    token: &str,
    body: Result<Json<Value>, JsonRejection>,
    role: ToolRole,
) -> Response {
    let known = session
        .parse::<SessionId>()
        .is_ok_and(|session| server.tokens.admits(&session, token));
    if !known {
        return StatusCode::NOT_FOUND.into_response();
    }
    handle(server, session, body, role).await
}

/// Answers one JSON-RPC message posted for `session`, which is offered the tools of `role`.
/// `body` is the message, or why the request's body could not be read as JSON: one that is no
/// JSON is a parse error, and any other refusal, such as a body over the limit or without the
/// JSON content type, keeps the status axum gives it.
async fn handle(
    server: &Server,
    session: &str,
    body: Result<Json<Value>, JsonRejection>,
    role: ToolRole,
) -> Response {
    let Ok(session) = session.parse::<SessionId>() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let message = match body {
        Ok(Json(message)) => message,
        Err(JsonRejection::JsonSyntaxError(_)) => return RpcError::Parse.response(&Value::Null),
        Err(rejection) => return rejection.into_response(),
    };
    let id = message.get("id");
    let method = message.get("method").and_then(Value::as_str);
    let versioned = message.get("jsonrpc").and_then(Value::as_str) == Some(JSON_RPC_VERSION);
    let (Some(method), true) = (method, versioned) else {
        return RpcError::InvalidRequest.response(id.unwrap_or(&Value::Null));
    };
    let Some(id) = id else {
        return StatusCode::ACCEPTED.into_response();
    };
    let params = message.get("params").unwrap_or(&Value::Null);
    let outcome = match method {
        "initialize" => Ok(initialize(params, role)),
        "ping" => Ok(json!({})),
        "tools/list" => {
            let note = server.notes.note(&session);
            Ok(json!({ "tools": tools(role, server.html.enabled(), note.as_deref()) }))
        }
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            call_tool(session, name, arguments, role, server)
                .await
                .map(|(text, is_error)| {
                    json!({
                        "content": [{ "type": "text", "text": text }],
                        "isError": is_error,
                    })
                })
        }
        _ => Err(RpcError::MethodNotFound),
    };
    match outcome {
        Ok(result) => {
            Json(json!({ "jsonrpc": JSON_RPC_VERSION, "id": id, "result": result })).into_response()
        }
        Err(error) => error.response(id),
    }
}

/// The `initialize` result: the protocol version, which is the client's when the server
/// speaks it and the newest the server speaks otherwise, the tools capability, and as the
/// server's `instructions` the tool guide of a session in `role`.
fn initialize(params: &Value, role: ToolRole) -> Value {
    let asked = params.get("protocolVersion").and_then(Value::as_str);
    let version = PROTOCOL_VERSIONS
        .into_iter()
        .find(|version| Some(*version) == asked)
        .unwrap_or(LATEST_PROTOCOL_VERSION);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": {} },
        "serverInfo": { "name": TOOL_SERVER, "version": env!("CARGO_PKG_VERSION") },
        "instructions": tool_guide(role),
    })
}

/// The tools the server offers a session in `role`, as `tools/list` describes them: core's
/// [`catalog::listing`] with each entry turned into JSON. The order, the session's `note` after
/// a proposal tool's description and `show_html`, listed only when `html` is set, are core's.
fn tools(role: ToolRole, html: bool, note: Option<&str>) -> Value {
    catalog::listing(role, html, note)
        .into_iter()
        .map(listed)
        .collect()
}

/// One entry of `tools/list`: the tool's name, description and input schema, and for a tool that
/// loads with the session the [`ALWAYS_LOAD`] mark under `_meta`. No other entry has a `_meta`.
fn listed(tool: ListedTool) -> Value {
    let mut entry = serde_json::Map::new();
    entry.insert("name".to_owned(), tool.name.into());
    entry.insert("description".to_owned(), tool.description.into());
    entry.insert("inputSchema".to_owned(), tool.schema);
    if tool.loads_at_start {
        entry.insert("_meta".to_owned(), json!({ ALWAYS_LOAD: true }));
    }
    Value::Object(entry)
}

/// Runs the tool `name` for `session` and returns the result text and whether it is an
/// error. The session's token is taken out of `arguments` before they are parsed. A call that
/// parses is either [answered here](answer_here) or sent on to wait for its answer.
///
/// A session that was closed after the guard let its request in has no token any more that could
/// be looked for, and nobody to answer its call: it is an error result and is not sent on.
///
/// # Errors
///
/// Returns [`RpcError::UnknownTool`] when the session is offered no tool named `name`.
async fn call_tool(
    session: SessionId,
    name: &str,
    arguments: Value,
    role: ToolRole,
    server: &Server,
) -> Result<(String, bool), RpcError> {
    let Some(token) = server.tokens.known_token(&session) else {
        tracing::warn!("a session called a tool while it was closed");
        return Ok((ANSWER_TIMED_OUT.to_owned(), true));
    };
    let endpoint = ToolEndpoint {
        token,
        ..ToolEndpoint::default()
    };
    let arguments = without_token(arguments, &endpoint);
    let tool = match parse_tool(name, arguments, role, server.html.enabled()) {
        Ok(tool) => tool,
        Err(Refused::Unknown) => return Err(RpcError::UnknownTool(name.to_owned())),
        Err(Refused::Unusable(text)) => return Ok((text, true)),
    };
    if let Some(answer) = tool.fixed_answer() {
        return Ok(answer_here(session, tool, answer, server));
    }
    let (reply, answer) = OneshotReply::new();
    let call = ToolCall {
        session,
        tool,
        reply: Arc::new(reply),
    };
    if server.calls.unbounded_send(call).is_err() {
        // The call is dropped with its reply, which ends the wait below at once.
        tracing::warn!("a tool call arrived with nobody to answer it");
    }
    Ok(
        match tokio::time::timeout(server.answer_timeout, answer).await {
            Ok(Ok(Ok(text))) => (text, false),
            Ok(Ok(Err(text))) => (text, true),
            // A dropped reply can never deliver, which is a timeout that came early.
            Ok(Err(_)) | Err(_) => (ANSWER_TIMED_OUT.to_owned(), true),
        },
    )
}

/// `arguments` with the token of `endpoint` taken out of every string in them, so that a call an
/// agent writes its own token into does not pass it on. The keys of an object are the arguments'
/// names and stay as they are.
fn without_token(arguments: Value, endpoint: &ToolEndpoint) -> Value {
    match arguments {
        Value::String(text) => Value::String(endpoint.redacted(&text)),
        Value::Array(items) => items
            .into_iter()
            .map(|item| without_token(item, endpoint))
            .collect(),
        Value::Object(fields) => fields
            .into_iter()
            .map(|(key, value)| (key, without_token(value, endpoint)))
            .collect(),
        plain @ (Value::Null | Value::Bool(_) | Value::Number(_)) => plain,
    }
}

/// Answers a call of `tool`, whose answer is `answer` whatever the core knows: one that is
/// accepted is sent on as a report before it is answered, and is an error result when nobody
/// takes reports any more; a refused one is only answered.
fn answer_here(
    session: SessionId,
    tool: PartiturTool,
    answer: ToolAnswer,
    server: &Server,
) -> (String, bool) {
    let text = match answer {
        Ok(text) => text,
        Err(refusal) => return (refusal, true),
    };
    let report = BackendEvent::ToolReported { session, tool };
    if server.reports.unbounded_send(report).is_err() {
        tracing::warn!("a tool was reported with nobody to take it in");
        return (ANSWER_TIMED_OUT.to_owned(), true);
    }
    (text, false)
}

/// Parses a call of the tool `name`.
///
/// # Errors
///
/// Returns [`Refused::Unknown`] when `name` is a [`ToolName`] not offered to a session in
/// `role`, or no such tool and no workflow tool offered to it, and [`Refused::Unusable`] with
/// the error result text when `arguments` do not fit the tool or `name` is `show_html` while
/// `html` is not set.
fn parse_tool(
    name: &str,
    arguments: Value,
    role: ToolRole,
    html: bool,
) -> Result<PartiturTool, Refused> {
    match ToolName::from_name(name) {
        Some(tool) if !tool.is_offered_to(role) => Err(Refused::Unknown),
        Some(ToolName::ShowHtml) if !html => Err(Refused::Unusable(HTML_UNAVAILABLE.to_owned())),
        Some(tool) => catalog::parse(tool, arguments, role)
            .map_err(|error| Refused::Unusable(error.to_string())),
        None => workflow::parse(name, arguments, role == ToolRole::Orchestrator)
            .map(PartiturTool::Workflow)
            .map_err(|error| match error {
                workflow::ParseError::Arguments(text) => Refused::Unusable(text),
                // Any error added later is no tool the server can name either.
                _ => Refused::Unknown,
            }),
    }
}

/// `router` answering at most `limit` requests at once, over all its URLs together; a request
/// beyond that waits for one to finish. The agents are few and each call is answered within
/// the answer timeout, so only a client gone wrong ever waits.
pub(crate) fn limited(router: Router, limit: usize) -> Router {
    router.layer(GlobalConcurrencyLimitLayer::new(limit))
}

#[cfg(test)]
mod tests;
