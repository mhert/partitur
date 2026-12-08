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
//! `show_svg` and `show_html` drawing tools and the `ask_user` tool last. `show_html` is
//! listed and served only once the server's [`HtmlOffer`] is enabled, that is, while a widget
//! engine runs; before that a call of it is an error result, `HTML cannot be shown here`. Only the orchestrator URL also lists and serves
//! the orchestration tools, before the workflow tools, and the run-level workflow tools. The
//! descriptions of `propose_session` and `propose_children` end with the session's note from
//! the server's [`ToolNotes`], which names the backends and models its project allows a
//! proposal to suggest, when it has one. A call of a tool the
//! URL does not list is an unknown tool. The server holds no tool of its own: every listed
//! schema is core's `ToolName::input_schema` and every call is read by core's `tools::parse` or
//! `workflow::parse`. A call is parsed, sent on as a [`ToolCall`] and
//! answered through its reply, or with an error result when no answer arrives in time. A
//! body is read up to a limit that fits the largest drawing at its worst JSON escaping, so a
//! drawing over its own limit still reaches the core and gets its answer, not a `413`.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{DefaultBodyLimit, Json, Path, Request, State};
use axum::http::{HeaderName, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use futures::channel::mpsc::UnboundedSender;
use partitur_core::tools as catalog;
use partitur_core::workflow;
use partitur_core::{
    MAX_DRAWING_BYTES, PartiturTool, SessionId, TOOL_SERVER, ToolCall, ToolName, ToolNotes,
    ToolRole,
};
use serde_json::{Value, json};

use crate::HtmlOffer;
use crate::guard::{self, Refusal};
use crate::reply::OneshotReply;
use crate::tokens::Tokens;

/// The only JSON-RPC version the server speaks.
const JSON_RPC_VERSION: &str = "2.0";
/// The JSON-RPC error code for a method the server does not offer.
const METHOD_NOT_FOUND: i64 = -32601;
/// The message of [`METHOD_NOT_FOUND`].
const METHOD_NOT_FOUND_MESSAGE: &str = "method not found";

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
/// refused with `405` and every other path is `404`. A tool call is sent on `calls` and
/// waits `answer_timeout` for its answer. `show_html` is listed and served only once `html` is
/// enabled. A session's note in `notes` follows the descriptions of its proposal tools. A body
/// over [`MAX_BODY_BYTES`] is refused with `413`.
///
/// Each of the three URLs is also served with one more segment, the session's token in
/// `tokens`; any other last segment is `404`. Before all of that, every request passes the
/// guard of the server that serves as `host`.
pub(crate) fn router(
    calls: UnboundedSender<ToolCall>,
    answer_timeout: Duration,
    html: HtmlOffer,
    notes: ToolNotes,
    tokens: Tokens,
    host: String,
) -> Router {
    let server = Server {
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
    Json(message): Json<Value>,
) -> Response {
    handle(&server, &session, &message, ToolRole::Plain).await
}

/// Answers one JSON-RPC message posted for the orchestrator session `session`.
async fn handle_orchestrator(
    State(server): State<Server>,
    Path(session): Path<String>,
    Json(message): Json<Value>,
) -> Response {
    handle(&server, &session, &message, ToolRole::Orchestrator).await
}

/// Answers one JSON-RPC message posted for the child session `session`.
async fn handle_child(
    State(server): State<Server>,
    Path(session): Path<String>,
    Json(message): Json<Value>,
) -> Response {
    handle(&server, &session, &message, ToolRole::Child).await
}

/// Answers one JSON-RPC message posted to the plain URL of `session` that ends with `token`.
async fn handle_plain_with_token(
    State(server): State<Server>,
    Path((session, token)): Path<(String, String)>,
    Json(message): Json<Value>,
) -> Response {
    handle_with_token(&server, &session, &token, &message, ToolRole::Plain).await
}

/// Answers one JSON-RPC message posted to the orchestrator URL of `session` that ends with
/// `token`.
async fn handle_orchestrator_with_token(
    State(server): State<Server>,
    Path((session, token)): Path<(String, String)>,
    Json(message): Json<Value>,
) -> Response {
    handle_with_token(&server, &session, &token, &message, ToolRole::Orchestrator).await
}

/// Answers one JSON-RPC message posted to the child URL of `session` that ends with `token`.
async fn handle_child_with_token(
    State(server): State<Server>,
    Path((session, token)): Path<(String, String)>,
    Json(message): Json<Value>,
) -> Response {
    handle_with_token(&server, &session, &token, &message, ToolRole::Child).await
}

/// Answers one JSON-RPC message posted to a URL of `session` that ends with `token`: as
/// [`handle`] does when that is the session's token, and with `404` for any other last
/// segment, which the guard let through because the request's header carried the token.
async fn handle_with_token(
    server: &Server,
    session: &str,
    token: &str,
    message: &Value,
    role: ToolRole,
) -> Response {
    let known = session
        .parse::<SessionId>()
        .is_ok_and(|session| server.tokens.admits(&session, token));
    if !known {
        return StatusCode::NOT_FOUND.into_response();
    }
    handle(server, session, message, role).await
}

/// Answers one JSON-RPC message posted for `session`, which is offered the tools of `role`.
async fn handle(server: &Server, session: &str, message: &Value, role: ToolRole) -> Response {
    let Ok(session) = session.parse::<SessionId>() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if message.get("jsonrpc").and_then(Value::as_str) != Some(JSON_RPC_VERSION) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Some(id) = message.get("id") else {
        return StatusCode::ACCEPTED.into_response();
    };
    let params = message.get("params").unwrap_or(&Value::Null);
    let outcome = match method {
        "initialize" => Ok(initialize(params)),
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
            let (text, is_error) = call_tool(session, name, arguments, role, server).await;
            Ok(json!({
                "content": [{ "type": "text", "text": text }],
                "isError": is_error,
            }))
        }
        _ => Err(json!({ "code": METHOD_NOT_FOUND, "message": METHOD_NOT_FOUND_MESSAGE })),
    };
    let reply = match outcome {
        Ok(result) => json!({ "jsonrpc": JSON_RPC_VERSION, "id": id, "result": result }),
        Err(error) => json!({ "jsonrpc": JSON_RPC_VERSION, "id": id, "error": error }),
    };
    Json(reply).into_response()
}

/// The `initialize` result: the client's protocol version back, and the tools capability.
fn initialize(params: &Value) -> Value {
    json!({
        "protocolVersion": params.get("protocolVersion").cloned().unwrap_or(Value::Null),
        "capabilities": { "tools": {} },
        "serverInfo": { "name": TOOL_SERVER, "version": env!("CARGO_PKG_VERSION") },
    })
}

/// The tools the server offers a session in `role`, as `tools/list` describes them: the
/// orchestration tools of [`catalog::offered`] for an orchestrator, then the workflow
/// tools, then the other tools of [`catalog::offered`] for the role in the order of
/// [`ToolName::ALL`], without `show_html` unless `html` is set. The session's `note`, when it
/// has one, follows the descriptions of `propose_session`, `propose_children` and `configure_children` after a blank
/// line.
fn tools(role: ToolRole, html: bool, note: Option<&str>) -> Value {
    let orchestrator = role == ToolRole::Orchestrator;
    let listed = |tool: ToolName| {
        let description = tool.spec().description_for(role);
        let description = match note {
            Some(note)
                if matches!(
                    tool,
                    ToolName::ProposeSession
                        | ToolName::ProposeChildren
                        | ToolName::ConfigureChildren
                ) =>
            {
                format!("{description}\n\n{note}")
            }
            _ => description.to_owned(),
        };
        json!({
            "name": tool.as_str(),
            "description": description,
            "inputSchema": tool.input_schema(role),
        })
    };
    let (orchestration, others): (Vec<_>, Vec<_>) = catalog::offered(role)
        .filter(|tool| html || *tool != ToolName::ShowHtml)
        .partition(|tool| tool.is_orchestration());
    let reporting = workflow::tools(orchestrator).into_iter().map(|tool| {
        json!({
            "name": tool.name,
            "description": tool.description,
            "inputSchema": (tool.schema)(),
        })
    });
    orchestration
        .into_iter()
        .map(listed)
        .chain(reporting)
        .chain(others.into_iter().map(listed))
        .collect()
}

/// Runs the tool `name` for `session` and returns the result text and whether it is an
/// error. A call that parses is sent on and waits for its answer.
async fn call_tool(
    session: SessionId,
    name: &str,
    arguments: Value,
    role: ToolRole,
    server: &Server,
) -> (String, bool) {
    let tool = match parse_tool(name, arguments, role, server.html.enabled()) {
        Ok(tool) => tool,
        Err(text) => return (text, true),
    };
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
    match tokio::time::timeout(server.answer_timeout, answer).await {
        Ok(Ok(Ok(text))) => (text, false),
        Ok(Ok(Err(text))) => (text, true),
        // A dropped reply can never deliver, which is a timeout that came early.
        Ok(Err(_)) | Err(_) => (ANSWER_TIMED_OUT.to_owned(), true),
    }
}

/// Parses a call of the tool `name`.
///
/// # Errors
///
/// Returns the error result text when `name` is a [`ToolName`] not offered to a session in
/// `role`, or no such tool and no workflow tool offered to it, or `arguments` do not fit it, or
/// `name` is `show_html` while `html` is not set.
fn parse_tool(
    name: &str,
    arguments: Value,
    role: ToolRole,
    html: bool,
) -> Result<PartiturTool, String> {
    match ToolName::from_name(name) {
        Some(tool) if !tool.is_offered_to(role) => Err(unknown_tool(name)),
        Some(ToolName::ShowHtml) if !html => Err(HTML_UNAVAILABLE.to_owned()),
        Some(tool) => catalog::parse(tool, arguments, role).map_err(|error| error.to_string()),
        None => workflow::parse(name, arguments, role == ToolRole::Orchestrator)
            .unwrap_or_else(|| Err(unknown_tool(name)))
            .map(PartiturTool::Workflow),
    }
}

/// The error result for a tool this server does not offer.
fn unknown_tool(name: &str) -> String {
    format!("unknown tool {name}")
}

#[cfg(test)]
mod tests;
