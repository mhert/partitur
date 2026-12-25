//! Partitur's MCP tool server, which every session calls over streamable HTTP.
//!
//! [`ToolServer::start`] serves the tools on a loopback port, on a thread of its own, and
//! hands every call it receives on: a workflow report and a question, whose answers depend on
//! the call alone, it answers itself and reports as a [`BackendEvent::ToolReported`] on the
//! channel of the backend's events, and every other call it sends on as a [`ToolCall`]. A session reaches it at the
//! [`ToolEndpoint`] that [`SessionEndpoints`] hands out: its URL, and its token, which the
//! server makes once per session and run and without which it refuses every request. A
//! session's token is forgotten when its backend closes it ([`ToolEndpoints::forget`]). Answering the call's reply answers
//! the agent; a call that is not answered within [`ANSWER_TIMEOUT`] fails. The `show_html` tool
//! is offered only after [`HtmlOffer::enable`], which the application calls once a widget
//! engine runs; `show_svg` is always offered. The descriptions of a session's proposal tools
//! end with its note from [`ToolServer::tool_notes`], which the application writes.

mod guard;
mod reply;
mod server;
mod tokens;

use std::io;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use futures::channel::mpsc::UnboundedSender;
use futures::channel::oneshot;
use partitur_core::{
    BackendEvent, SessionId, ToolCall, ToolEndpoint, ToolEndpoints, ToolNotes, ToolRole,
};
use thiserror::Error;
use tokio::net::TcpListener;

use crate::tokens::Tokens;

/// How long a tool call waits for its answer before it fails.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(30);

/// The name of the thread the server runs on.
const THREAD_NAME: &str = "partitur-mcp";

/// How many requests the server answers at once; one more waits for one of them to finish.
const MAX_CONCURRENT_REQUESTS: usize = 64;

/// Why the tool server could not start.
#[derive(Debug, Error)]
pub enum McpError {
    /// No loopback port could be bound and served.
    #[error("failed to start Partitur's tool server")]
    Listen(#[source] io::Error),
    /// The server's async runtime could not be built.
    #[error("failed to build Partitur's tool server's runtime")]
    Runtime(#[source] io::Error),
    /// The server's thread could not be spawned.
    #[error("failed to spawn Partitur's tool server's thread")]
    Spawn(#[source] io::Error),
}

/// Where each session reaches the tool server, and with which token.
#[derive(Debug, Clone)]
pub struct SessionEndpoints {
    /// The server's address as a URL, without a trailing slash.
    base: String,
    /// The sessions' tokens, shared with the server.
    tokens: Tokens,
}

/// Whether the server offers `show_html`, which needs a widget engine to render the page. Off
/// until [`HtmlOffer::enable`]; clones share the one switch.
#[derive(Debug, Clone, Default)]
pub struct HtmlOffer(Arc<AtomicBool>);

impl HtmlOffer {
    /// Starts offering `show_html`.
    pub fn enable(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    /// Whether `show_html` is offered.
    pub(crate) fn enabled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

impl ToolEndpoints for SessionEndpoints {
    /// Where `session` reaches its tools in `role`: the URL `{base}/{session}` for a plain
    /// session, with `/orchestrator` for an orchestrator and `/child` for a child, and the
    /// session's token, which is made on the first call and the same for every role and every
    /// later call. A checker is offered no tool: its endpoint is empty and no token is made.
    fn endpoint(&self, session: &SessionId, role: ToolRole) -> ToolEndpoint {
        let suffix = match role {
            ToolRole::Checker => return ToolEndpoint::default(),
            ToolRole::Plain => "",
            ToolRole::Orchestrator => "/orchestrator",
            ToolRole::Child => "/child",
        };
        ToolEndpoint {
            url: format!("{}/{session}{suffix}", self.base),
            token: self.tokens.token_of(session),
        }
    }

    /// Forgets the token of `session`: the server refuses it from now on, and the session's
    /// next endpoint has a new one.
    fn forget(&self, session: &SessionId) {
        self.tokens.forget(session);
    }
}

/// The running tool server. Dropping it stops the server, ending calls still in flight, and
/// waits for its thread.
#[derive(Debug)]
pub struct ToolServer {
    endpoints: SessionEndpoints,
    html: HtmlOffer,
    notes: ToolNotes,
    /// Dropping it tells the server to stop.
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl ToolServer {
    /// Starts the server on a free loopback port. A tool it answers itself is sent on
    /// `reports`, before the agent is answered; every other call it receives is sent on `calls`.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Runtime`] when the async runtime cannot be built,
    /// [`McpError::Listen`] when no loopback port can be bound and served, and
    /// [`McpError::Spawn`] when the server's thread cannot be spawned.
    pub fn start(
        reports: UnboundedSender<BackendEvent>,
        calls: UnboundedSender<ToolCall>,
    ) -> Result<Self, McpError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(McpError::Runtime)?;
        let (listener, host) = listen(&runtime).map_err(McpError::Listen)?;
        let tokens = Tokens::default();
        let (stop, stopped) = oneshot::channel::<()>();
        let html = HtmlOffer::default();
        let notes = ToolNotes::default();
        let router = server::limited(
            server::router(
                reports,
                calls,
                ANSWER_TIMEOUT,
                html.clone(),
                notes.clone(),
                tokens.clone(),
                host.clone(),
            ),
            MAX_CONCURRENT_REQUESTS,
        );
        let thread = std::thread::Builder::new()
            .name(THREAD_NAME.to_owned())
            .spawn(move || {
                // Dropping the runtime when the stop comes cancels every connection with it.
                runtime.block_on(async move {
                    tokio::select! {
                        _ = axum::serve(listener, router).into_future() => {
                            tracing::warn!("Partitur's tool server stopped serving"); // coverage: axum::serve never finishes on its own (it retries failed accepts), so no test can reach this
                        }
                        _ = stopped => {}
                    }
                });
            })
            .map_err(McpError::Spawn)?;
        Ok(Self {
            endpoints: SessionEndpoints {
                base: format!("http://{host}"),
                tokens,
            },
            html,
            notes,
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    /// The switch that makes the server offer `show_html`, shared with the server.
    pub fn html_offer(&self) -> HtmlOffer {
        self.html.clone()
    }

    /// The notes of the sessions' proposal tools, shared with the server, which the
    /// application writes.
    pub fn tool_notes(&self) -> ToolNotes {
        self.notes.clone()
    }

    /// Where each session reaches the server.
    pub fn endpoints(&self) -> SessionEndpoints {
        self.endpoints.clone()
    }
}

impl Drop for ToolServer {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            // A thread that panicked has stopped serving all the same.
            let _ = thread.join();
        }
    }
}

/// Binds a free loopback port, registered with `runtime`, and returns its listener with its
/// address, `127.0.0.1:<port>`.
///
/// # Errors
///
/// Returns the I/O error when no port can be bound, the listener cannot be made
/// non-blocking or `runtime` cannot register it.
fn listen(runtime: &tokio::runtime::Runtime) -> io::Result<(TcpListener, String)> {
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    listener.set_nonblocking(true)?;
    let host = listener.local_addr()?.to_string();
    let _runtime = runtime.enter();
    Ok((TcpListener::from_std(listener)?, host))
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::mpsc;
    use std::time::Duration;

    use futures::StreamExt;
    use futures::channel::mpsc::{UnboundedReceiver, unbounded};
    use partitur_core::{SessionId, ToolEndpoint, ToolEndpoints};
    use serde_json::{Value, json};

    use super::*;

    /// Posts `body` to `endpoint` with its token over a fresh TCP connection and returns the
    /// raw response, or the error the connection ended with.
    fn exchange(endpoint: &ToolEndpoint, body: &str) -> std::io::Result<String> {
        post(
            &endpoint.url,
            &[("Authorization", &endpoint.bearer())],
            body,
        )
    }

    /// Posts `body` to `url` with `headers` over a fresh TCP connection and returns the raw
    /// response, or the error the connection ended with.
    fn post(url: &str, headers: &[(&str, &str)], body: &str) -> std::io::Result<String> {
        let (address, path) = url
            .strip_prefix("http://")
            .and_then(|rest| rest.split_once('/'))
            .unwrap();
        let headers = headers.iter().fold(String::new(), |lines, (name, value)| {
            lines + name + ": " + value + "\r\n"
        });
        let request = format!(
            "POST /{path} HTTP/1.1\r\nHost: {address}\r\n{headers}Content-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let mut stream = TcpStream::connect(address)?;
        stream.write_all(request.as_bytes())?;
        let mut response = String::new();
        stream.read_to_string(&mut response)?;
        Ok(response)
    }

    /// A started server with the reports and the calls it sends on.
    fn started() -> (
        ToolServer,
        UnboundedReceiver<BackendEvent>,
        UnboundedReceiver<ToolCall>,
    ) {
        let (report_sender, reports) = unbounded();
        let (call_sender, calls) = unbounded();
        let server = ToolServer::start(report_sender, call_sender).unwrap();
        (server, reports, calls)
    }

    #[test]
    fn the_started_server_answers_a_ping_over_tcp() {
        let (server, _reports, _calls) = started();
        let url = server
            .endpoints()
            .endpoint(&SessionId::new(), ToolRole::Plain);

        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}).to_string();
        let response = exchange(&url, &body).unwrap();

        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 200 OK"), "response {response}");
        assert_eq!(
            serde_json::from_str::<Value>(body).unwrap(),
            json!({"jsonrpc": "2.0", "id": 1, "result": {}})
        );
    }

    #[test]
    fn the_server_offers_show_html_once_its_offer_is_enabled() {
        let (server, _reports, _calls) = started();
        let url = server
            .endpoints()
            .endpoint(&SessionId::new(), ToolRole::Plain);
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}).to_string();
        let offered = |response: &str| response.contains("\"show_html\"");

        assert!(!offered(&exchange(&url, &body).unwrap()));
        server.html_offer().enable();
        assert!(offered(&exchange(&url, &body).unwrap()));
    }

    #[test]
    fn the_server_lists_the_notes_written_to_its_tool_notes() {
        let (server, _reports, _calls) = started();
        let session = SessionId::new();
        let url = server.endpoints().endpoint(&session, ToolRole::Plain);
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}).to_string();
        let noted = |response: &str| response.contains("Backends you may suggest: a.");

        assert!(!noted(&exchange(&url, &body).unwrap()));
        server
            .tool_notes()
            .replace(std::collections::HashMap::from([(
                session,
                "Backends you may suggest: a.".to_owned(),
            )]));
        assert!(noted(&exchange(&url, &body).unwrap()));
    }

    #[tokio::test]
    async fn dropping_the_server_stops_it_with_a_call_in_flight() {
        let (server, _reports, mut calls) = started();
        let url = server
            .endpoints()
            .endpoint(&SessionId::new(), ToolRole::Orchestrator);
        let body = json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {"name": "send_to_child", "arguments": {
                "session_id": SessionId::new().to_string(),
                "prompt": "Also add tests",
            }},
        })
        .to_string();
        let (ended, ended_receiver) = mpsc::channel();
        let client = std::thread::spawn(move || {
            let response = exchange(&url, &body);
            ended.send(()).unwrap();
            response
        });
        let call = tokio::time::timeout(Duration::from_secs(5), calls.next())
            .await
            .unwrap()
            .unwrap();
        assert!(call.reply.is_waiting());

        drop(server);

        assert!(!call.reply.is_waiting(), "the call is still served");
        ended_receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("the request outlived the server");
        let response = client.join().unwrap();
        assert!(
            response
                .as_ref()
                .map_or(true, |text| !text.contains("200 OK")),
            "response {response:?}"
        );
    }

    #[test]
    fn the_started_server_refuses_a_call_without_its_token() {
        let (server, _reports, _calls) = started();
        let endpoint = server
            .endpoints()
            .endpoint(&SessionId::new(), ToolRole::Plain);
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}).to_string();

        let bare = post(&endpoint.url, &[], &body).unwrap();
        assert!(bare.starts_with("HTTP/1.1 401 "), "response {bare}");

        let in_url = post(&endpoint.url_with_token(), &[], &body).unwrap();
        assert!(in_url.starts_with("HTTP/1.1 200 OK"), "response {in_url}");

        let renamed = endpoint.url.replace("127.0.0.1", "localhost");
        let foreign = post(&renamed, &[("Authorization", &endpoint.bearer())], &body).unwrap();
        assert!(foreign.starts_with("HTTP/1.1 403 "), "response {foreign}");
    }

    #[test]
    fn a_forgotten_sessions_token_is_refused_by_the_started_server() {
        let (server, _reports, _calls) = started();
        let endpoints = server.endpoints();
        let session = SessionId::new();
        let old = ToolEndpoints::endpoint(&endpoints, &session, ToolRole::Plain);
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}).to_string();
        assert!(
            exchange(&old, &body)
                .unwrap()
                .starts_with("HTTP/1.1 200 OK")
        );

        ToolEndpoints::forget(&endpoints, &session);

        let refused = exchange(&old, &body).unwrap();
        assert!(refused.starts_with("HTTP/1.1 401 "), "response {refused}");
        let new = ToolEndpoints::endpoint(&endpoints, &session, ToolRole::Plain);
        assert_eq!(new.url, old.url);
        assert_ne!(new.token, old.token);
        assert!(
            exchange(&new, &body)
                .unwrap()
                .starts_with("HTTP/1.1 200 OK")
        );
    }

    #[test]
    fn a_checker_gets_no_endpoint() {
        let (server, _reports, _calls) = started();
        let endpoint = server
            .endpoints()
            .endpoint(&SessionId::new(), ToolRole::Checker);
        assert_eq!(endpoint, ToolEndpoint::default());
    }

    #[test]
    fn each_role_has_its_url_suffix() {
        let (server, _reports, _calls) = started();
        let session = SessionId::new();

        let endpoints = server.endpoints();
        let plain = endpoints.endpoint(&session, ToolRole::Plain);
        let orchestrator = endpoints.endpoint(&session, ToolRole::Orchestrator);
        let child = endpoints.endpoint(&session, ToolRole::Child);
        assert_eq!(plain.token.len(), 64);
        assert_eq!(orchestrator.token, plain.token);
        assert_eq!(child.token, plain.token);
        assert_ne!(
            endpoints.endpoint(&SessionId::new(), ToolRole::Plain).token,
            plain.token
        );
        let (plain, orchestrator, child) = (plain.url, orchestrator.url, child.url);

        let port = plain
            .strip_prefix("http://127.0.0.1:")
            .and_then(|rest| rest.strip_suffix(&format!("/{session}")))
            .unwrap_or_else(|| panic!("url {plain}"));
        assert_ne!(port.parse::<u16>().unwrap(), 0);
        assert_eq!(orchestrator, format!("{plain}/orchestrator"));
        assert_eq!(child, format!("{plain}/child"));
    }

    #[test]
    fn errors_say_what_failed() {
        let cases = [
            (
                McpError::Listen(std::io::Error::other("no port")),
                "failed to start Partitur's tool server",
            ),
            (
                McpError::Runtime(std::io::Error::other("no runtime")),
                "failed to build Partitur's tool server's runtime",
            ),
            (
                McpError::Spawn(std::io::Error::other("no thread")),
                "failed to spawn Partitur's tool server's thread",
            ),
        ];

        for (error, message) in cases {
            assert_eq!(error.to_string(), message);
            assert!(std::error::Error::source(&error).is_some());
        }
    }
}
