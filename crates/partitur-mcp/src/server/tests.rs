#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::HashMap;
use std::sync::LazyLock;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use futures::StreamExt;
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use http_body_util::BodyExt;
use partitur_core::{
    BackendEvent, Drawing, DrawingKind, GateDecision, ModuleEvent, OrchestratorTool, PeerTool,
    ProposedChild, Question, QuestionOption, RepositoryId, SessionId, SessionTool,
    SuperpowersV7Event, TOO_LARGE, TitleSource, ToolEndpoint, ToolNotes,
};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::*;

/// The host every router under test serves as.
const HOST: &str = "127.0.0.1:4000";

/// The tokens of every router under test. Each test's sessions are its own, so sharing them
/// lets [`send`] find the token of the session a path names.
static TOKENS: LazyLock<Tokens> = LazyLock::new(Tokens::default);

/// A router under test, the calls it reports and the session it is posted for.
struct Harness {
    router: Router,
    /// The token of `session`.
    token: String,
    calls: UnboundedReceiver<ToolCall>,
    reports: UnboundedReceiver<BackendEvent>,
    session: SessionId,
    html: HtmlOffer,
    notes: ToolNotes,
}

fn harness_with(answer_timeout: Duration) -> Harness {
    let (sender, calls) = unbounded();
    let (report_sender, reports) = unbounded();
    let html = HtmlOffer::default();
    let notes = ToolNotes::default();
    let session = SessionId::new();
    Harness {
        router: router(
            report_sender,
            sender,
            answer_timeout,
            html.clone(),
            notes.clone(),
            TOKENS.clone(),
            HOST.to_owned(),
        ),
        calls,
        reports,
        token: TOKENS.token_of(&session),
        session,
        html,
        notes,
    }
}

fn harness() -> Harness {
    harness_with(Duration::from_millis(200))
}

/// The status, the content type and the body of one response.
struct Answer {
    status: StatusCode,
    www_authenticate: Option<String>,
    content_type: Option<String>,
    body: Vec<u8>,
}

impl Answer {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

/// Sends a request as the agent of the session `path` names does: to the server's own host,
/// with that session's token in the `Authorization` header. A path that names no session is
/// sent without a token.
async fn send(router: &Router, method: Method, path: &str, body: &str) -> Answer {
    let session = path
        .trim_start_matches('/')
        .split('/')
        .next()
        .and_then(|segment| segment.parse::<SessionId>().ok());
    let bearer = session.map(|session| format!("Bearer {}", TOKENS.token_of(&session)));
    let mut headers = vec![("host", HOST)];
    if let Some(bearer) = &bearer {
        headers.push(("authorization", bearer));
    }
    send_raw(router, method, path, &headers, body).await
}

/// Sends a request with `headers` and no other header but the JSON content type.
async fn send_raw(
    router: &Router,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Answer {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let request = request.body(Body::from(body.to_owned())).unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let (content_type, www_authenticate) = {
        let header_of = |name: header::HeaderName| {
            response
                .headers()
                .get(name)
                .map(|value| value.to_str().unwrap().to_owned())
        };
        (
            header_of(header::CONTENT_TYPE),
            header_of(header::WWW_AUTHENTICATE),
        )
    };
    let body = response.into_body().collect().await.unwrap().to_bytes();
    Answer {
        status,
        content_type,
        www_authenticate,
        body: body.to_vec(),
    }
}

/// Posts `body` to the URL of an orchestrator session.
async fn post(harness: &Harness, body: &Value) -> Answer {
    let path = format!("/{}/orchestrator", harness.session);
    send(&harness.router, Method::POST, &path, &body.to_string()).await
}

/// Posts `body` to the URL of a plain session.
async fn post_plain(harness: &Harness, body: &Value) -> Answer {
    let path = format!("/{}", harness.session);
    send(&harness.router, Method::POST, &path, &body.to_string()).await
}

/// Posts `body` to the URL of a child session.
async fn post_child(harness: &Harness, body: &Value) -> Answer {
    let path = format!("/{}/child", harness.session);
    send(&harness.router, Method::POST, &path, &body.to_string()).await
}

fn call(name: &str, arguments: &Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    })
}

fn tool_result(text: &str, is_error: bool) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 7,
        "result": {"content": [{"type": "text", "text": text}], "isError": is_error},
    })
}

/// The answer to a call of `name`, a tool the session is not offered.
fn unknown_tool(name: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 7,
        "error": {"code": -32602, "message": format!("unknown tool {name}")},
    })
}

fn propose_api() -> Value {
    json!({"children": [
        {"repository": "api", "prompt": "Add the endpoint", "title": "API endpoint"}
    ]})
}

/// The next call the router reported, or `None` when none arrives within a second, so a
/// call that never reaches the core fails the test instead of hanging it.
async fn next_call(harness: &mut Harness) -> Option<ToolCall> {
    tokio::time::timeout(Duration::from_secs(1), harness.calls.next())
        .await
        .ok()
        .flatten()
}

/// Posts `body` to an orchestrator URL on a task of its own, so the test can answer the
/// call it reports.
fn spawn_post(harness: &Harness, body: Value) -> tokio::task::JoinHandle<Answer> {
    let router = harness.router.clone();
    let path = format!("/{}/orchestrator", harness.session);
    tokio::spawn(async move { send(&router, Method::POST, &path, &body.to_string()).await })
}

#[tokio::test]
async fn initialize_answers_a_version_the_server_speaks() {
    let harness = harness();
    let version_for = async |params: Value| {
        let body = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": params});
        post(&harness, &body).await.json()["result"]["protocolVersion"].clone()
    };

    assert_eq!(PROTOCOL_VERSIONS.first(), Some(&LATEST_PROTOCOL_VERSION));
    for version in PROTOCOL_VERSIONS {
        assert_eq!(
            version_for(json!({"protocolVersion": version})).await,
            version
        );
    }
    for unknown in [
        json!({"protocolVersion": "2099-01-01"}),
        json!({"protocolVersion": "1.0"}),
        json!({"protocolVersion": null}),
        json!({"protocolVersion": 3}),
        json!({}),
        Value::Null,
    ] {
        assert_eq!(
            version_for(unknown.clone()).await,
            LATEST_PROTOCOL_VERSION,
            "{unknown}"
        );
    }
}

#[tokio::test]
async fn initialize_echoes_the_protocol_version_and_offers_tools() {
    let harness = harness();

    let answer = post(
        &harness,
        &json!({
            "jsonrpc": "2.0",
            "id": 0,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "claude-code", "version": "2"},
            },
        }),
    )
    .await;

    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.content_type.as_deref(), Some("application/json"));
    assert_eq!(
        answer.json(),
        json!({
            "jsonrpc": "2.0",
            "id": 0,
            "result": {
                "protocolVersion": "2025-06-18",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "partitur", "version": env!("CARGO_PKG_VERSION")},
                "instructions": tool_guide(ToolRole::Orchestrator),
            },
        })
    );
}

/// Posts `body` to the URL of a session in `role`.
async fn post_as(harness: &Harness, role: ToolRole, body: &Value) -> Answer {
    match role {
        ToolRole::Plain => post_plain(harness, body).await,
        ToolRole::Orchestrator => post(harness, body).await,
        ToolRole::Child => post_child(harness, body).await,
        ToolRole::Checker => panic!("a command checker has no URL"),
    }
}

/// The result of `initialize` on the URL of a session in `role`.
async fn initialized_as(role: ToolRole) -> Value {
    let harness = harness();
    let answer = post_as(
        &harness,
        role,
        &json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}}),
    )
    .await;
    assert_eq!(answer.status, StatusCode::OK);
    answer.json()["result"].clone()
}

/// The entries of `tools/list` on the URL of a session in `role`.
async fn listed_as(role: ToolRole) -> Vec<Value> {
    let harness = harness();
    let answer = post_as(&harness, role, &list()).await;
    assert_eq!(answer.status, StatusCode::OK);
    answer.json()["result"]["tools"].as_array().unwrap().clone()
}

#[tokio::test]
async fn initialize_carries_the_guide_of_the_urls_role() {
    let mut guides = Vec::new();
    for role in [ToolRole::Plain, ToolRole::Orchestrator, ToolRole::Child] {
        let result = initialized_as(role).await;
        assert_eq!(result["instructions"], tool_guide(role), "{role:?}");
        guides.push(tool_guide(role));
    }
    // Each role has a guide of its own, so the comparison above tells the URLs apart.
    assert_eq!(guides.iter().filter(|guide| guide.is_empty()).count(), 0);
    guides.sort();
    guides.dedup();
    assert_eq!(guides.len(), 3);
}

#[tokio::test]
async fn tools_list_marks_only_the_orchestration_tools_as_loading_at_the_start() {
    let tools = listed_as(ToolRole::Orchestrator).await;
    let marked: Vec<_> = tools
        .iter()
        .filter(|tool| tool.get("_meta").is_some())
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    let orchestration: Vec<_> = catalog::orchestration().map(ToolName::as_str).collect();
    assert_eq!(marked, orchestration);
    assert_eq!(marked.len(), 6);
    for tool in tools.iter().filter(|tool| tool.get("_meta").is_some()) {
        assert_eq!(tool["_meta"], json!({ "anthropic/alwaysLoad": true }));
    }

    for role in [ToolRole::Plain, ToolRole::Child] {
        let tools = listed_as(role).await;
        assert!(!tools.is_empty(), "{role:?}");
        assert!(
            tools.iter().all(|tool| tool.get("_meta").is_none()),
            "{role:?}"
        );
    }
}

#[tokio::test]
async fn the_child_url_answers_initialize() {
    let harness = harness();

    let answer = post_child(
        &harness,
        &json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}}),
    )
    .await;

    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.json()["result"]["serverInfo"]["name"], "partitur");
}

#[tokio::test]
async fn initialized_is_accepted_without_a_body() {
    let harness = harness();

    let answer = post(
        &harness,
        &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    )
    .await;

    assert_eq!(answer.status, StatusCode::ACCEPTED);
    assert!(answer.body.is_empty(), "body {:?}", answer.body);
}

#[tokio::test]
async fn a_get_is_refused_with_405() {
    let harness = harness();
    for path in [
        format!("/{}", harness.session),
        format!("/{}/orchestrator", harness.session),
    ] {
        let answer = send(&harness.router, Method::GET, &path, "").await;

        assert_eq!(answer.status, StatusCode::METHOD_NOT_ALLOWED, "for {path}");
    }
}

#[tokio::test]
async fn ping_answers_an_empty_result() {
    let harness = harness();

    let answer = post(
        &harness,
        &json!({"jsonrpc": "2.0", "id": "p", "method": "ping"}),
    )
    .await;

    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(
        answer.json(),
        json!({"jsonrpc": "2.0", "id": "p", "result": {}})
    );
}

#[tokio::test]
async fn tools_list_names_the_orchestration_tools_with_their_schemas() {
    let harness = harness();

    let answer = post(
        &harness,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
    )
    .await;

    assert_eq!(answer.status, StatusCode::OK);
    let tools: Value = serde_json::from_str(
        r#"[
            {
                "name": "propose_children",
                "_meta": {"anthropic/alwaysLoad": true},
                "description": "proposes one child session per entry. The proposal is shown to the user for approval; end your turn after calling it. You are woken with the started children and their session ids, or with the rejection and the user's note. base suggests the branch a new branch starts from. Settings you leave out follow your own; the user can change every one on the card.",
                "inputSchema": {"properties":{"children":{"items":{"properties":{"backend":{"description":"A backend name from Partitur's configuration; a suggestion the user can change","type":"string"},"base":{"description":"A local branch a new branch starts from","type":"string"},"branch":{"description":"Which branch the session works on","oneOf":[{"const":"as_is","type":"string"},{"const":"existing","type":"string"},{"const":"new","type":"string"}]},"branch_name":{"description":"The new branch's name, or the existing branch with `branch: existing`","type":"string"},"effort":{"description":"The effort's name as the agent lists it","type":"string"},"folder":{"description":"The folder the session works in","oneOf":[{"const":"main_checkout","type":"string"},{"const":"worktree","type":"string"}]},"model":{"description":"The model's name as the agent lists it","type":"string"},"prompt":{"type":"string"},"repository":{"description":"The repository's directory name","type":"string"},"review":{"description":"When the session's commits are reviewed","oneOf":[{"const":"none","type":"string"},{"const":"each_unit","type":"string"},{"const":"at_end","type":"string"}]},"title":{"description":"A short title for the child session","type":"string"}},"required":["repository","prompt","title"],"type":"object"},"minItems":1,"type":"array"}},"required":["children"],"type":"object"}
            },
            {
                "name": "send_to_child",
                "_meta": {"anthropic/alwaysLoad": true},
                "description": "sends a follow-up prompt to a child; it is queued while the child is mid-turn unless a gate or question is open. Prompts still queued when the child's turn was cancelled are held until you or the user prompt it again; then they go out first, oldest first, and this prompt after them (use cancel_child to drop them instead). At a gate the child waits at, decision \"approve\" approves it, with the prompt after the approval when given, and \"changes\" asks for the changes the prompt names; a child that asks a question is answered by a prompt without a decision.",
                "inputSchema": {"type":"object","properties":{"session_id":{"type":"string"},"prompt":{"type":"string"},"decision":{"type":"string","enum":["approve","changes"]}},"required":["session_id"]}
            },
            {
                "name": "list_children",
                "_meta": {"anthropic/alwaysLoad": true},
                "description": "lists your children with their title, repository, session id and status and, for a child that has them, its workflow step and the gate or question it waits at.",
                "inputSchema": {"type":"object","properties":{}}
            },
            {
                "name": "cancel_child",
                "_meta": {"anthropic/alwaysLoad": true},
                "description": "stops a child's current turn; its result then reaches you as a child result marked cancelled. It also drops every prompt you sent the child that has not gone out yet, whether the child is in a turn or idle, and says how many it dropped: call it before you change course with a child that may still hold stale prompts.",
                "inputSchema": {"type":"object","properties":{"session_id":{"type":"string"}},"required":["session_id"]}
            },
            {
                "name": "get_child_result",
                "_meta": {"anthropic/alwaysLoad": true},
                "description": "returns a child's last final message and its status and, when it has them, its workflow step and the gate or question it waits at.",
                "inputSchema": {"type":"object","properties":{"session_id":{"type":"string"}},"required":["session_id"]}
            },
            {
                "name": "configure_children",
                "_meta": {"anthropic/alwaysLoad": true},
                "description": "proposes new settings for running children, one entry per child. The proposal is shown to the user for approval; end your turn after calling it. You are woken with what was approved per child, or with the rejection and the user's note. Settings you leave out stay as the child has them. A change for a child in a turn applies when that turn ends. A backend change starts a new agent that remembers nothing of the child's conversation: send it what it needs with send_to_child afterwards.",
                "inputSchema": {"type":"object","properties":{"children":{"type":"array","items":{"type":"object","properties":{"session_id":{"type":"string","description":"The child's session id"},"backend":{"type":"string","description":"A backend name from Partitur's configuration; a suggestion the user can change"},"model":{"type":"string","description":"The model's name as the agent lists it"},"effort":{"type":"string","description":"The effort's name as the agent lists it"},"review":{"description":"When the session's commits are reviewed","oneOf":[{"type":"string","const":"none"},{"type":"string","const":"each_unit"},{"type":"string","const":"at_end"}]}},"required":["session_id"]},"minItems":1}},"required":["children"]}
            }
        ]"#,
    )
    .unwrap();
    let listed = answer.json()["result"]["tools"].clone();
    assert_eq!(
        listed.as_array().unwrap()[..catalog::orchestration().count()],
        tools.as_array().unwrap()[..]
    );
}

#[tokio::test]
async fn tools_list_describes_every_catalogued_tool() {
    let harness = harness();

    let answer = post(
        &harness,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
    )
    .await;

    let tools = answer.json()["result"]["tools"].clone();
    let tools = tools.as_array().unwrap();
    let catalogue = catalogue();
    assert_eq!(tools.len(), catalogue.len());
    for (tool, (name, description)) in tools.iter().zip(catalogue) {
        assert_eq!(tool["name"], name);
        assert_eq!(tool["description"], description);
        assert!(!tool["inputSchema"].is_null(), "{name}");
    }
    let workflow = &tools[catalog::orchestration().count()..tools.len() - 5];
    for (tool, listed) in workflow.iter().zip(workflow::tools(true)) {
        assert_eq!(tool["inputSchema"], (listed.schema)(), "{}", listed.name);
    }
}

/// The names and descriptions of both catalogues, orchestration tools first.
fn catalogue() -> Vec<(&'static str, &'static str)> {
    catalog::orchestration()
        .map(|tool| (tool.as_str(), tool.spec().description))
        .chain(
            workflow::tools(true)
                .into_iter()
                .map(|tool| (tool.name, tool.description)),
        )
        .chain(
            catalog::offered(ToolRole::Orchestrator)
                .filter(|tool| !tool.is_orchestration() && *tool != ToolName::ShowHtml)
                .map(|tool| {
                    (
                        tool.as_str(),
                        tool.spec().description_for(ToolRole::Orchestrator),
                    )
                }),
        )
        .collect()
}

/// The names `tools/list` offered in `answer`.
fn listed_names(answer: &Answer) -> Vec<String> {
    answer.json()["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect()
}

fn names(catalogue: impl IntoIterator<Item = (&'static str, &'static str)>) -> Vec<String> {
    catalogue
        .into_iter()
        .map(|(name, _)| name.to_owned())
        .collect()
}

/// The names of the workflow tools a session is offered.
fn workflow_names(orchestrator: bool) -> Vec<String> {
    workflow::tools(orchestrator)
        .into_iter()
        .map(|tool| tool.name.to_owned())
        .collect()
}

/// The names of the peer tools a session is offered; `propose_session` only a plain one.
fn peer_names(plain: bool) -> Vec<String> {
    ["propose_session", "list_sessions", "read_session"]
        .into_iter()
        .filter(|name| plain || *name != "propose_session")
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn a_plain_session_lists_the_peer_tools() {
    let harness = harness();

    let answer = post_plain(&harness, &list()).await;

    for name in [
        ToolName::ProposeSession,
        ToolName::ListSessions,
        ToolName::ReadSession,
    ] {
        let tool = listed(&answer, name.as_str());
        assert_eq!(
            tool["description"],
            name.spec().description,
            "{}",
            name.as_str()
        );
        assert!(!tool["inputSchema"].is_null(), "{}", name.as_str());
    }
    let propose = listed(&answer, "propose_session");
    let expected: Value = serde_json::from_str(r#"{"properties":{"backend":{"description":"A backend name from Partitur's configuration; a suggestion the user can change","type":"string"},"base":{"description":"A local branch a new branch starts from","type":"string"},"branch":{"description":"Which branch the session works on","oneOf":[{"const":"as_is","type":"string"},{"const":"existing","type":"string"},{"const":"new","type":"string"}]},"branch_name":{"description":"The new branch's name, or the existing branch with `branch: existing`","type":"string"},"effort":{"description":"The effort's name as the agent lists it","type":"string"},"folder":{"description":"The folder the session works in","oneOf":[{"const":"main_checkout","type":"string"},{"const":"worktree","type":"string"}]},"model":{"description":"The model's name as the agent lists it","type":"string"},"prompt":{"type":"string"},"repository":{"description":"The repository's directory name; defaults to yours","type":"string"},"review":{"description":"When the session's commits are reviewed","oneOf":[{"const":"none","type":"string"},{"const":"each_unit","type":"string"},{"const":"at_end","type":"string"}]},"title":{"description":"A short title for the new session","type":"string"}},"required":["prompt"],"type":"object"}"#).unwrap();
    assert_eq!(propose["inputSchema"], expected);
    assert_eq!(
        listed(&answer, "list_sessions")["inputSchema"],
        json!({"type": "object", "properties": {}})
    );
    assert_eq!(
        listed(&answer, "read_session")["inputSchema"],
        json!({
            "type": "object",
            "properties": {
                "session_id": {"type": "string"},
                "page": {"type": "integer", "minimum": 1},
            },
            "required": ["session_id"],
        })
    );
    let names = listed_names(&answer);
    let position = |name: &str| names.iter().position(|listed| listed == name).unwrap();
    assert!(position("bmad_v6_12_finish_workflow") < position("propose_session"));
    assert!(position("read_session") < position("rename_session"));
}

#[tokio::test]
async fn children_and_orchestrators_list_only_list_and_read() {
    let mut harness = harness();
    let body = call("propose_session", &json!({"prompt": "Go"}));

    for answer in [
        post_child(&harness, &list()).await,
        post(&harness, &list()).await,
    ] {
        assert!(listed(&answer, "propose_session").is_null());
        assert!(!listed(&answer, "list_sessions").is_null());
        assert!(!listed(&answer, "read_session").is_null());
    }
    for answer in [
        post_child(&harness, &body).await,
        post(&harness, &body).await,
    ] {
        assert_eq!(answer.json(), unknown_tool("propose_session"));
    }
    assert!(
        harness.calls.try_recv().is_err(),
        "the call reached the core"
    );
}

#[tokio::test]
async fn propose_session_parses_its_arguments() {
    let mut harness = harness();
    let response = spawn_plain_post(&harness, call("propose_session", &json!({"prompt": "Go"})));
    let reported = next_call(&mut harness).await.unwrap();
    assert_eq!(
        reported.tool,
        PartiturTool::from(PeerTool::ProposeSession {
            suggested: partitur_core::Suggested::default(),
            repository: None,
            title: String::new(),
            prompt: "Go".into(),
            base: None,
        })
    );
    reported.reply.send(Ok("proposed".into()));
    assert_eq!(
        response.await.unwrap().json(),
        tool_result("proposed", false)
    );

    let response = spawn_plain_post(
        &harness,
        call(
            "propose_session",
            &json!({"title": "T", "prompt": "Go", "repository": "api", "base": "main"}),
        ),
    );
    let reported = next_call(&mut harness).await.unwrap();
    assert_eq!(
        reported.tool,
        PartiturTool::from(PeerTool::ProposeSession {
            suggested: partitur_core::Suggested::default(),
            repository: Some(RepositoryId::try_from("api").unwrap()),
            title: "T".into(),
            prompt: "Go".into(),
            base: Some("main".into()),
        })
    );
    reported.reply.send(Ok("proposed".into()));
    response.await.unwrap();

    let answer = post_plain(
        &harness,
        &call(
            "propose_session",
            &json!({"prompt": "Go", "repository": "a/b"}),
        ),
    )
    .await;
    assert_eq!(
        answer.json(),
        tool_result("repository \"a/b\" must be a directory name", true)
    );
    assert!(harness.calls.try_recv().is_err());
}

#[tokio::test]
async fn report_workspace_parses_its_arguments() {
    let mut harness = harness();
    let response = spawn_child_post(
        &harness,
        call(
            "report_workspace",
            &json!({"branch": "feat/x", "repository": "api", "worktree": "/w"}),
        ),
    );
    let reported = next_call(&mut harness).await.unwrap();
    assert_eq!(
        reported.tool,
        PartiturTool::ReportWorkspace {
            repository: Some(RepositoryId::try_from("api").unwrap()),
            branch: "feat/x".into(),
            worktree: Some("/w".into()),
        }
    );
    reported.reply.send(Ok("recorded".into()));
    assert_eq!(
        response.await.unwrap().json(),
        tool_result("recorded", false)
    );

    let response = spawn_plain_post(
        &harness,
        call("report_workspace", &json!({"branch": "feat/x"})),
    );
    let reported = next_call(&mut harness).await.unwrap();
    assert_eq!(
        reported.tool,
        PartiturTool::ReportWorkspace {
            repository: None,
            branch: "feat/x".into(),
            worktree: None,
        }
    );
    reported.reply.send(Ok("recorded".into()));
    response.await.unwrap();
}

#[tokio::test]
async fn report_workspace_refuses_a_bad_repository() {
    let mut harness = harness();

    let answer = post_child(
        &harness,
        &call(
            "report_workspace",
            &json!({"branch": "feat/x", "repository": "a/b"}),
        ),
    )
    .await;

    assert_eq!(
        answer.json(),
        tool_result("repository \"a/b\" must be a directory name", true)
    );
    assert!(harness.calls.try_recv().is_err());
}

#[tokio::test]
async fn list_sessions_parses_on_every_url() {
    let mut harness = harness();
    for body in [
        spawn_plain_post(&harness, call("list_sessions", &json!({}))),
        spawn_post(&harness, call("list_sessions", &json!({}))),
        spawn_child_post(&harness, call("list_sessions", &json!({}))),
    ] {
        let reported = next_call(&mut harness).await.unwrap();
        assert_eq!(reported.tool, PartiturTool::from(PeerTool::ListSessions));
        reported.reply.send(Ok("listed".into()));
        assert_eq!(body.await.unwrap().json(), tool_result("listed", false));
    }
}

#[tokio::test]
async fn read_session_parses_session_and_page() {
    let mut harness = harness();
    let target = SessionId::new();
    let response = spawn_child_post(
        &harness,
        call(
            "read_session",
            &json!({"session_id": target.to_string(), "page": 2}),
        ),
    );
    let reported = next_call(&mut harness).await.unwrap();
    assert_eq!(
        reported.tool,
        PartiturTool::from(PeerTool::ReadSession {
            session: target.clone(),
            page: Some(2),
        })
    );
    reported.reply.send(Ok("read".into()));
    response.await.unwrap();

    let response = spawn_post(
        &harness,
        call("read_session", &json!({"session_id": target.to_string()})),
    );
    let reported = next_call(&mut harness).await.unwrap();
    assert_eq!(
        reported.tool,
        PartiturTool::from(PeerTool::ReadSession {
            session: target.clone(),
            page: None,
        })
    );
    reported.reply.send(Ok("read".into()));
    response.await.unwrap();

    let bad = post_plain(&harness, &call("read_session", &json!({"session_id": "x"}))).await;
    assert_eq!(
        bad.json(),
        tool_result("session_id \"x\" is not a session id", true)
    );
    let zero = post_plain(
        &harness,
        &call(
            "read_session",
            &json!({"session_id": target.to_string(), "page": 0}),
        ),
    )
    .await;
    assert_eq!(zero.json(), tool_result("page must be at least 1", true));
    assert!(harness.calls.try_recv().is_err());
}

#[tokio::test]
async fn a_plain_session_lists_the_bmad_workflow_tools() {
    let harness = harness();

    let answer = post_plain(
        &harness,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
    )
    .await;

    let listed = listed_names(&answer);
    let mut expected = workflow_names(false);
    expected.extend(peer_names(true));
    expected.push("rename_session".to_owned());
    expected.push("request_review".to_owned());
    expected.push("report_workspace".to_owned());
    expected.push("show_svg".to_owned());
    expected.push("show_image".to_owned());
    expected.push("ask_user".to_owned());
    assert_eq!(listed, expected);
    for name in [
        "superpowers_v7_start_session",
        "bmad_v6_12_start_workflow",
        "bmad_v6_12_request_document_approval",
        "bmad_v6_12_finish_workflow",
    ] {
        assert!(listed.iter().any(|listed| listed == name), "{name}");
    }
}

#[tokio::test]
async fn an_orchestrator_lists_both_catalogues() {
    let harness = harness();

    let answer = post(
        &harness,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
    )
    .await;

    let mut expected =
        names(catalog::orchestration().map(|tool| (tool.as_str(), tool.spec().description)));
    expected.extend(workflow_names(true));
    expected.extend(peer_names(false));
    expected.push("rename_session".to_owned());
    expected.push("show_svg".to_owned());
    expected.push("show_image".to_owned());
    expected.push("ask_user".to_owned());
    assert_eq!(listed_names(&answer), expected);
    assert_eq!(listed_names(&answer), names(catalogue()));
}

#[tokio::test]
async fn orchestration_tools_are_unknown_on_a_plain_url() {
    let mut harness = harness();

    let answer = post_plain(&harness, &call("list_children", &json!({}))).await;

    assert_eq!(answer.json(), unknown_tool("list_children"));
    assert!(
        harness.calls.try_recv().is_err(),
        "the call reached the core"
    );
}

#[tokio::test]
async fn run_level_tools_are_unknown_on_a_plain_url() {
    let mut harness = harness();
    let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});

    let plain = listed_names(&post_plain(&harness, &list).await);
    let orchestrator = listed_names(&post(&harness, &list).await);
    let answer = post_plain(
        &harness,
        &call(
            "bmad_v6_12_start_run",
            &json!({"topic": "Invoices", "path": "epic"}),
        ),
    )
    .await;

    assert!(!plain.iter().any(|name| name == "bmad_v6_12_start_run"));
    assert!(
        orchestrator
            .iter()
            .any(|name| name == "bmad_v6_12_start_run")
    );
    assert_eq!(answer.json(), unknown_tool("bmad_v6_12_start_run"));
    assert!(
        harness.calls.try_recv().is_err(),
        "the call reached the core"
    );
}

/// The tool of the report that already waits for the core, which must be for the harness's
/// session.
fn sent_report(harness: &mut Harness) -> PartiturTool {
    match harness.reports.try_recv() {
        Ok(BackendEvent::ToolReported { session, tool }) => {
            assert_eq!(session, harness.session);
            tool
        }
        other => panic!("no report: {other:?}"),
    }
}

#[tokio::test]
async fn a_report_is_sent_on_before_it_is_answered() {
    let mut harness = harness();

    let answer = post_plain(
        &harness,
        &call("superpowers_v7_start_task", &json!({"n": 2, "note": "why"})),
    )
    .await;

    assert_eq!(
        sent_report(&mut harness),
        PartiturTool::from(ModuleEvent::from(SuperpowersV7Event::StartTask {
            n: 2,
            note: Some("why".into()),
        }))
    );
    assert_eq!(answer.json(), tool_result("recorded", false));
    assert!(
        harness.calls.try_recv().is_err(),
        "the report waits for an answer of the core"
    );
}

#[tokio::test]
async fn a_report_nobody_takes_is_an_error() {
    let mut harness = harness();
    harness.reports.close();

    let answer = post_plain(
        &harness,
        &call("superpowers_v7_start_brainstorming", &json!({})),
    )
    .await;

    assert_eq!(
        answer.json(),
        tool_result("Partitur did not answer the tool call in time", true)
    );
}

#[tokio::test]
async fn a_question_that_does_not_hold_is_refused_and_not_reported() {
    let mut harness = harness();

    let answer = post_plain(
        &harness,
        &call(
            "ask_user",
            &json!({"question": "How?", "options": [{"label": "A"}]}),
        ),
    )
    .await;

    assert_eq!(
        answer.json(),
        tool_result("ask_user takes 2 to 6 options, got 1", true)
    );
    assert!(
        harness.reports.try_recv().is_err(),
        "the question was sent on"
    );
    assert!(
        harness.calls.try_recv().is_err(),
        "the question was sent on"
    );
}

#[tokio::test]
async fn an_unversioned_superpowers_name_is_an_unknown_tool() {
    let mut harness = harness();
    let body = call("superpowers_start_brainstorming", &json!({}));

    for answer in [
        post_plain(&harness, &body).await,
        post(&harness, &body).await,
    ] {
        assert_eq!(
            answer.json(),
            unknown_tool("superpowers_start_brainstorming")
        );
    }
    assert!(
        harness.calls.try_recv().is_err(),
        "the call reached the core"
    );
}

#[tokio::test]
async fn superpowers_calls_work_on_an_orchestrator_url_too() {
    let mut harness = harness();

    let answer = post(
        &harness,
        &call("superpowers_v7_start_brainstorming", &json!({})),
    )
    .await;

    assert_eq!(
        sent_report(&mut harness),
        PartiturTool::from(ModuleEvent::from(SuperpowersV7Event::StartBrainstorming))
    );
    assert_eq!(answer.json(), tool_result("recorded", false));
}

#[tokio::test]
async fn malformed_superpowers_arguments_are_tool_errors_without_a_call() {
    let mut harness = harness();
    let cases = [
        (
            "superpowers_v7_start_execution",
            json!({"mode": "batch"}),
            "unknown variant `batch`, expected `subagent` or `inline`",
        ),
        (
            "superpowers_v7_request_design_approval",
            json!({}),
            "missing field `path`",
        ),
    ];

    for (name, arguments, text) in cases {
        let answer = post_plain(&harness, &call(name, &arguments)).await;

        assert_eq!(answer.json(), tool_result(text, true), "for {name}");
    }
    assert!(
        harness.calls.try_recv().is_err(),
        "a malformed call reached the core"
    );
}

#[tokio::test]
async fn both_urls_list_ask_user_last_with_its_schema() {
    let harness = harness();
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});

    for answer in [
        post_plain(&harness, &request).await,
        post(&harness, &request).await,
    ] {
        let tools = answer.json()["result"]["tools"].clone();
        let ask = tools.as_array().unwrap().last().unwrap().clone();
        assert_eq!(ask["name"], "ask_user");
        assert_eq!(
            ask["description"],
            "asks the user to choose between 2 to 6 named options; the user picks one or answers in their own words. End your turn after calling it: the answer arrives as your next prompt."
        );
        let schema = &ask["inputSchema"];
        assert_eq!(schema["required"], json!(["question", "options"]));
        assert_eq!(schema["properties"]["question"]["type"], "string");
        let options = &schema["properties"]["options"];
        assert_eq!(options["type"], "array");
        assert_eq!(options["minItems"], 2);
        assert_eq!(options["maxItems"], 6);
        assert_eq!(options["items"]["required"], json!(["label"]));
        assert_eq!(options["items"]["properties"]["label"]["type"], "string");
        assert_eq!(
            options["items"]["properties"]["description"]["type"],
            "string"
        );
    }
}

#[tokio::test]
async fn an_ask_user_call_reaches_the_core_as_a_question() {
    let mut harness = harness();
    let answer = post_plain(
        &harness,
        &call(
            "ask_user",
            &json!({"question": "How?", "options": [
                {"label": "A"},
                {"label": "B", "description": "b"},
            ]}),
        ),
    )
    .await;

    assert_eq!(
        sent_report(&mut harness),
        PartiturTool::AskUser(Question {
            text: "How?".into(),
            options: vec![
                QuestionOption {
                    label: "A".into(),
                    description: None,
                },
                QuestionOption {
                    label: "B".into(),
                    description: Some("b".into()),
                },
            ],
        })
    );
    assert_eq!(
        answer.json(),
        tool_result(
            "The question is shown to the user. End your turn now; the user's answer arrives \
             as your next prompt: one option's label, or text of their own.",
            false
        )
    );
}

#[tokio::test]
async fn a_sessions_token_is_taken_out_of_the_calls_it_makes() {
    let mut harness = harness();
    let token = harness.token.clone();

    post_plain(
        &harness,
        &call(
            "ask_user",
            &json!({"question": format!("Is {token} mine?"), "options": [
                {"label": "A"},
                {"label": "B", "description": format!("Bearer {token}")},
            ]}),
        ),
    )
    .await;

    assert_eq!(
        sent_report(&mut harness),
        PartiturTool::AskUser(Question {
            text: "Is <token> mine?".into(),
            options: vec![
                QuestionOption {
                    label: "A".into(),
                    description: None,
                },
                QuestionOption {
                    label: "B".into(),
                    description: Some("Bearer <token>".into()),
                },
            ],
        })
    );
}

#[test]
fn only_the_strings_of_a_calls_arguments_lose_the_token() {
    let token = "0123456789abcdef0123456789abcdef";
    let endpoint = ToolEndpoint {
        url: String::new(),
        token: token.into(),
    };
    let without = json!({"n": 2, "on": true, "none": null, "list": ["a", {"b": "c"}]});

    assert_eq!(without_token(without.clone(), &endpoint), without);
    assert_eq!(
        without_token(json!({ token: [1, { "deep": token }] }), &endpoint),
        json!({ token: [1, { "deep": "<token>" }] })
    );
}

/// The guard admits a request before its body was read, and the session may be closed until
/// then. Its token is not known any more, so nothing could take it out of the call.
#[tokio::test]
async fn a_call_of_a_session_closed_meanwhile_is_not_sent_on() {
    let (reports, mut reported) = unbounded();
    let (calls, mut called) = unbounded();
    let server = Server {
        reports,
        calls,
        answer_timeout: Duration::from_millis(200),
        html: HtmlOffer::default(),
        notes: ToolNotes::default(),
        tokens: Tokens::default(),
        host: HOST.to_owned(),
    };

    for (name, arguments) in [
        ("superpowers_v7_start_brainstorming", json!({})),
        ("list_sessions", json!({})),
    ] {
        let session = SessionId::new();
        let answer = call_tool(session, name, arguments, ToolRole::Plain, &server).await;

        assert_eq!(answer, Ok((ANSWER_TIMED_OUT.to_owned(), true)));
    }
    assert!(reported.try_recv().is_err(), "a report was sent on");
    assert!(called.try_recv().is_err(), "a call was sent on");
}

#[tokio::test]
async fn malformed_ask_user_arguments_are_tool_errors_without_a_call() {
    let mut harness = harness();

    let answer = post_plain(
        &harness,
        &call("ask_user", &json!({"question": "How?", "options": "A"})),
    )
    .await;

    let result = &answer.json()["result"];
    assert_eq!(result["isError"], true);
    assert!(
        harness.calls.try_recv().is_err(),
        "a malformed call reached the core"
    );
}

/// Posts `body` to a plain URL on a task of its own.
fn spawn_plain_post(harness: &Harness, body: Value) -> tokio::task::JoinHandle<Answer> {
    let router = harness.router.clone();
    let path = format!("/{}", harness.session);
    tokio::spawn(async move { send(&router, Method::POST, &path, &body.to_string()).await })
}

fn spawn_child_post(harness: &Harness, body: Value) -> tokio::task::JoinHandle<Answer> {
    let router = harness.router.clone();
    let path = format!("/{}/child", harness.session);
    tokio::spawn(async move { send(&router, Method::POST, &path, &body.to_string()).await })
}

fn list() -> Value {
    json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})
}

/// The listed tool `name`, or `Null` when it is not listed.
fn listed(answer: &Answer, name: &str) -> Value {
    answer.json()["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == name)
        .cloned()
        .unwrap_or(Value::Null)
}

fn title_only() -> Value {
    json!({"type": "object", "properties": {"title": {"type": "string"}}, "required": ["title"]})
}

#[tokio::test]
async fn a_plain_session_lists_rename_without_session_id() {
    let harness = harness();

    let answer = post_plain(&harness, &list()).await;

    let rename = listed(&answer, "rename_session");
    assert_eq!(rename["inputSchema"], title_only());
    assert_eq!(
        rename["description"],
        "renames this session. The title replaces any earlier one, also one the user typed."
    );
    assert!(listed(&answer, "propose_title").is_null());
}

#[tokio::test]
async fn an_orchestrator_lists_rename_with_session_id() {
    let harness = harness();

    let answer = post(&harness, &list()).await;

    let rename = listed(&answer, "rename_session");
    assert_eq!(
        rename["inputSchema"],
        json!({
            "type": "object",
            "properties": {"title": {"type": "string"}, "session_id": {"type": "string"}},
            "required": ["title"],
        })
    );
    assert_eq!(
        rename["description"],
        "renames this session, or the child session_id. The title replaces any earlier one, also one the user typed: list_children marks such a title \"set by you\", so weigh it against a child's proposal before you replace it."
    );
    assert!(listed(&answer, "propose_title").is_null());
}

#[tokio::test]
async fn a_child_lists_propose_title_and_no_rename() {
    let harness = harness();

    let answer = post_child(&harness, &list()).await;

    let propose = listed(&answer, "propose_title");
    assert_eq!(propose["inputSchema"], title_only());
    assert_eq!(
        propose["description"],
        "proposes a new title for this session to your orchestrator, which decides. Call it when your work drifted from your title."
    );
    let mut expected = workflow_names(false);
    expected.extend(peer_names(false));
    expected.push("propose_title".to_owned());
    expected.push("request_review".to_owned());
    expected.push("report_workspace".to_owned());
    expected.push("show_svg".to_owned());
    expected.push("show_image".to_owned());
    expected.push("ask_user".to_owned());
    assert_eq!(listed_names(&answer), expected);
}

#[tokio::test]
async fn rename_parses_into_its_tool_call() {
    let mut harness = harness();
    let child = SessionId::new();

    let plain = spawn_plain_post(&harness, call("rename_session", &json!({"title": "Auth"})));
    let renamed = next_call(&mut harness).await.unwrap();
    assert_eq!(
        renamed.tool,
        PartiturTool::from(SessionTool::Rename {
            title: "Auth".into(),
            session: None,
        })
    );
    renamed.reply.send(Ok("renamed".into()));
    assert_eq!(plain.await.unwrap().json(), tool_result("renamed", false));

    let orchestrator = spawn_post(
        &harness,
        call(
            "rename_session",
            &json!({"title": "Auth", "session_id": child.to_string()}),
        ),
    );
    let renamed = next_call(&mut harness).await.unwrap();
    assert_eq!(
        renamed.tool,
        PartiturTool::from(SessionTool::Rename {
            title: "Auth".into(),
            session: Some(child),
        })
    );
    renamed.reply.send(Ok("renamed".into()));
    assert_eq!(
        orchestrator.await.unwrap().json(),
        tool_result("renamed", false)
    );
}

#[tokio::test]
async fn propose_title_parses_on_the_child_url() {
    let mut harness = harness();

    let response = spawn_child_post(&harness, call("propose_title", &json!({"title": "Auth"})));

    let proposed = next_call(&mut harness).await.unwrap();
    assert_eq!(proposed.session, harness.session);
    assert_eq!(
        proposed.tool,
        PartiturTool::from(SessionTool::ProposeTitle {
            title: "Auth".into()
        })
    );
    proposed.reply.send(Ok("sent to the orchestrator".into()));
    assert_eq!(
        response.await.unwrap().json(),
        tool_result("sent to the orchestrator", false)
    );
}

#[tokio::test]
async fn request_review_is_listed_for_plain_and_child_not_orchestrator() {
    let harness = harness();

    let plain = post_plain(&harness, &list()).await;
    let child = post_child(&harness, &list()).await;
    let orchestrator = post(&harness, &list()).await;

    let spec = ToolName::RequestReview.spec();
    for answer in [&plain, &child] {
        let tool = listed(answer, "request_review");
        assert_eq!(tool["description"], spec.description);
        assert_eq!(
            tool["inputSchema"]["required"],
            json!(["summary"]),
            "{tool}"
        );
        assert_eq!(
            tool["inputSchema"]["properties"]["summary"]["type"],
            "string"
        );
    }
    assert!(listed(&orchestrator, "request_review").is_null());
    assert_eq!(
        parse_tool(
            "request_review",
            json!({"summary": "x"}),
            ToolRole::Orchestrator,
            false
        )
        .err(),
        Some(Refused::Unknown)
    );
}

#[tokio::test]
async fn request_review_parses_its_summary() {
    let mut harness = harness();

    let response = spawn_plain_post(
        &harness,
        call("request_review", &json!({"summary": "Adds the endpoint"})),
    );

    let requested = next_call(&mut harness).await.unwrap();
    assert_eq!(requested.session, harness.session);
    assert_eq!(
        requested.tool,
        PartiturTool::RequestReview {
            summary: "Adds the endpoint".into()
        }
    );
    requested.reply.send(Ok("review requested".into()));
    assert_eq!(
        response.await.unwrap().json(),
        tool_result("review requested", false)
    );
    let missing = parse_tool("request_review", json!({}), ToolRole::Plain, false);
    assert!(missing.is_err());
}

#[tokio::test]
async fn rename_with_session_id_on_a_plain_url_is_refused() {
    let mut harness = harness();
    let body = call(
        "rename_session",
        &json!({"title": "Auth", "session_id": SessionId::new().to_string()}),
    );

    let answer = post_plain(&harness, &body).await;

    assert_eq!(
        answer.json(),
        tool_result("session_id is only for an orchestrator", true)
    );
    assert!(
        harness.calls.try_recv().is_err(),
        "the call reached the core"
    );
}

#[tokio::test]
async fn a_malformed_title_tool_call_is_an_error_without_a_call() {
    let mut harness = harness();

    let rename = post_plain(&harness, &call("rename_session", &json!({}))).await;
    let session = post(
        &harness,
        &call(
            "rename_session",
            &json!({"title": "A", "session_id": "nope"}),
        ),
    )
    .await;
    let propose = post_child(&harness, &call("propose_title", &json!({"title": 3}))).await;

    assert_eq!(rename.json()["result"]["isError"], true);
    assert_eq!(
        session.json(),
        tool_result("session_id \"nope\" is not a session id", true)
    );
    assert_eq!(propose.json()["result"]["isError"], true);
    assert!(harness.calls.try_recv().is_err(), "a call reached the core");
}

#[tokio::test]
async fn propose_title_is_unknown_off_the_child_url() {
    let mut harness = harness();
    let body = call("propose_title", &json!({"title": "Auth"}));

    let plain = post_plain(&harness, &body).await;
    let orchestrator = post(&harness, &body).await;

    for answer in [plain, orchestrator] {
        assert_eq!(answer.json(), unknown_tool("propose_title"));
    }
    assert!(
        harness.calls.try_recv().is_err(),
        "the call reached the core"
    );
}

#[tokio::test]
async fn rename_is_unknown_on_the_child_url() {
    let mut harness = harness();

    let answer = post_child(&harness, &call("rename_session", &json!({"title": "Auth"}))).await;

    assert_eq!(answer.json(), unknown_tool("rename_session"));
    assert!(
        harness.calls.try_recv().is_err(),
        "the call reached the core"
    );
}

#[tokio::test]
async fn orchestration_tools_are_unknown_on_the_child_url() {
    let mut harness = harness();

    let answer = post_child(&harness, &call("list_children", &json!({}))).await;

    assert_eq!(answer.json(), unknown_tool("list_children"));
    assert!(
        harness.calls.try_recv().is_err(),
        "the call reached the core"
    );
}

#[tokio::test]
async fn a_propose_children_call_reaches_the_core_and_returns_its_answer() {
    let mut harness = harness();
    let response = spawn_post(&harness, call("propose_children", &propose_api()));

    let reported = next_call(&mut harness).await.unwrap();
    assert_eq!(reported.session, harness.session);
    assert_eq!(
        reported.tool,
        OrchestratorTool::ProposeChildren(vec![ProposedChild {
            suggested: partitur_core::Suggested::default(),
            repository: RepositoryId::try_from("api").unwrap(),
            prompt: "Add the endpoint".into(),
            title: "API endpoint".into(),
            title_source: TitleSource::Given,
            base: None,
        }])
        .into()
    );
    assert!(reported.reply.is_waiting());
    reported
        .reply
        .send(Ok("proposal recorded, awaiting approval".into()));

    let answer = response.await.unwrap();
    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(
        answer.json(),
        tool_result("proposal recorded, awaiting approval", false)
    );
}

#[tokio::test]
async fn an_error_answer_is_an_error_result() {
    let mut harness = harness();
    let response = spawn_post(&harness, call("propose_children", &propose_api()));

    let reported = next_call(&mut harness).await.unwrap();
    reported.reply.send(Err("unknown repository".into()));

    let answer = response.await.unwrap();
    assert_eq!(answer.json(), tool_result("unknown repository", true));
}

#[tokio::test]
async fn a_send_to_child_call_carries_the_child_id() {
    let mut harness = harness();
    let child = SessionId::new();
    let response = spawn_post(
        &harness,
        call(
            "send_to_child",
            &json!({"session_id": child.to_string(), "prompt": "Also add tests"}),
        ),
    );

    let reported = next_call(&mut harness).await.unwrap();
    assert_eq!(reported.session, harness.session);
    assert_eq!(
        reported.tool,
        OrchestratorTool::SendToChild {
            child,
            prompt: "Also add tests".into(),
            decision: None,
        }
        .into()
    );
    reported.reply.send(Ok("queued".into()));

    assert_eq!(response.await.unwrap().json(), tool_result("queued", false));
}

#[tokio::test]
async fn a_send_to_child_call_carries_its_decision_without_a_prompt() {
    let mut harness = harness();
    let child = SessionId::new();
    let response = spawn_post(
        &harness,
        call(
            "send_to_child",
            &json!({"session_id": child.to_string(), "decision": "approve"}),
        ),
    );

    let reported = next_call(&mut harness).await.unwrap();
    assert_eq!(
        reported.tool,
        OrchestratorTool::SendToChild {
            child: child.clone(),
            prompt: String::new(),
            decision: Some(GateDecision::Approve),
        }
        .into()
    );
    reported.reply.send(Ok("sent".into()));
    assert_eq!(response.await.unwrap().json(), tool_result("sent", false));

    let response = spawn_post(
        &harness,
        call(
            "send_to_child",
            &json!({"session_id": child.to_string(), "prompt": "Fix x", "decision": "changes"}),
        ),
    );

    let reported = next_call(&mut harness).await.unwrap();
    assert_eq!(
        reported.tool,
        OrchestratorTool::SendToChild {
            child,
            prompt: "Fix x".into(),
            decision: Some(GateDecision::Changes),
        }
        .into()
    );
    reported.reply.send(Ok("sent".into()));
    assert_eq!(response.await.unwrap().json(), tool_result("sent", false));
}

#[tokio::test]
async fn list_children_parses_without_arguments() {
    let mut harness = harness();
    let response = spawn_post(&harness, call("list_children", &json!({})));

    let reported = next_call(&mut harness).await.unwrap();
    assert_eq!(reported.session, harness.session);
    assert_eq!(reported.tool, OrchestratorTool::ListChildren.into());
    reported.reply.send(Ok("no children yet".into()));

    assert_eq!(
        response.await.unwrap().json(),
        tool_result("no children yet", false)
    );
}

#[tokio::test]
async fn cancel_child_parses_the_session_id() {
    let mut harness = harness();
    let child = SessionId::new();
    let response = spawn_post(
        &harness,
        call("cancel_child", &json!({"session_id": child.to_string()})),
    );

    let reported = next_call(&mut harness).await.unwrap();
    assert_eq!(reported.session, harness.session);
    assert_eq!(
        reported.tool,
        OrchestratorTool::CancelChild { child }.into()
    );
    reported.reply.send(Ok("cancel requested".into()));

    assert_eq!(
        response.await.unwrap().json(),
        tool_result("cancel requested", false)
    );
}

#[tokio::test]
async fn get_child_result_parses_the_session_id() {
    let mut harness = harness();
    let child = SessionId::new();
    let response = spawn_post(
        &harness,
        call(
            "get_child_result",
            &json!({"session_id": child.to_string()}),
        ),
    );

    let reported = next_call(&mut harness).await.unwrap();
    assert_eq!(reported.session, harness.session);
    assert_eq!(
        reported.tool,
        OrchestratorTool::GetChildResult { child }.into()
    );
    reported.reply.send(Ok("the result".into()));

    assert_eq!(
        response.await.unwrap().json(),
        tool_result("the result", false)
    );
}

#[tokio::test]
async fn malformed_arguments_are_tool_errors_without_a_call() {
    let mut harness = harness();
    let cases = [
        (
            call(
                "propose_children",
                &json!({"children": [
                    {"repository": "../api", "prompt": "Add the endpoint", "title": "API endpoint"}
                ]}),
            ),
            r#"repository "../api" must be a directory name"#.to_owned(),
        ),
        (
            call(
                "send_to_child",
                &json!({"session_id": "child-1", "prompt": "Also add tests"}),
            ),
            r#"session_id "child-1" is not a session id"#.to_owned(),
        ),
        (
            call(
                "send_to_child",
                &json!({"session_id": SessionId::new().to_string(), "decision": "maybe"}),
            ),
            "unknown variant `maybe`, expected `approve` or `changes`".to_owned(),
        ),
        (
            call("cancel_child", &json!({"session_id": "child-1"})),
            r#"session_id "child-1" is not a session id"#.to_owned(),
        ),
        (
            call("get_child_result", &json!({"session_id": "child-2"})),
            r#"session_id "child-2" is not a session id"#.to_owned(),
        ),
    ];

    for (body, text) in cases {
        let answer = post(&harness, &body).await;

        assert_eq!(answer.json(), tool_result(&text, true), "for {body}");
    }
    assert!(
        harness.calls.try_recv().is_err(),
        "a malformed call reached the core"
    );
}

#[tokio::test]
async fn an_unanswered_call_times_out_as_an_error() {
    let mut harness = harness();

    let answer = post(&harness, &call("propose_children", &propose_api())).await;

    assert_eq!(
        answer.json(),
        tool_result("Partitur did not answer the tool call in time", true)
    );
    assert!(harness.calls.try_recv().is_ok());
}

#[tokio::test]
async fn a_reply_after_the_timeout_reports_not_waiting() {
    let mut harness = harness_with(Duration::from_millis(10));

    let answer = post(&harness, &call("propose_children", &propose_api())).await;

    assert_eq!(
        answer.json(),
        tool_result("Partitur did not answer the tool call in time", true)
    );
    let reported = harness.calls.try_recv().unwrap();
    assert!(!reported.reply.is_waiting());
    reported.reply.send(Ok("too late".into()));
}

#[tokio::test]
async fn a_call_nobody_receives_fails_at_once() {
    let harness = harness_with(Duration::from_secs(30));
    let Harness {
        router,
        calls,
        session,
        ..
    } = harness;
    drop(calls);
    let body = call("propose_children", &propose_api()).to_string();

    let answer = tokio::time::timeout(
        Duration::from_secs(1),
        send(
            &router,
            Method::POST,
            &format!("/{session}/orchestrator"),
            &body,
        ),
    )
    .await
    .expect("the call waited for a reply nobody can send");

    assert_eq!(
        answer.json(),
        tool_result("Partitur did not answer the tool call in time", true)
    );
}

#[tokio::test]
async fn unknown_methods_sessions_and_bodies_are_rejected() {
    let harness = harness();
    let path = format!("/{}", harness.session);

    let unknown = post(
        &harness,
        &json!({"jsonrpc": "2.0", "id": 3, "method": "resources/list"}),
    )
    .await;
    assert_eq!(unknown.status, StatusCode::OK);
    assert_eq!(
        unknown.json(),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "error": {"code": -32601, "message": "method not found"},
        })
    );

    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}).to_string();
    let no_session = send(&harness.router, Method::POST, "/not-a-uuid", &ping).await;
    assert_eq!(no_session.status, StatusCode::UNAUTHORIZED);
    let no_orchestrator_session = send(
        &harness.router,
        Method::POST,
        "/not-a-uuid/orchestrator",
        &ping,
    )
    .await;
    assert_eq!(no_orchestrator_session.status, StatusCode::UNAUTHORIZED);
    let other_suffix = send(
        &harness.router,
        Method::POST,
        &format!("{path}/other"),
        &ping,
    )
    .await;
    assert_eq!(other_suffix.status, StatusCode::NOT_FOUND);
}

/// The envelope of the JSON-RPC error `code` with `message` for the request `id`.
fn rpc_error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

#[tokio::test]
async fn a_body_that_is_no_json_is_a_parse_error() {
    let harness = harness();
    let path = format!("/{}", harness.session);

    for body in ["{", "", "{\"jsonrpc\": \"2.0\",", "nonsense"] {
        let answer = send(&harness.router, Method::POST, &path, body).await;

        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{body:?}");
        assert_eq!(answer.content_type.as_deref(), Some("application/json"));
        assert_eq!(
            answer.json(),
            rpc_error(&Value::Null, -32700, "parse error"),
            "{body:?}"
        );
    }
}

#[tokio::test]
async fn a_body_that_is_no_json_rpc_request_is_an_invalid_request() {
    let harness = harness();
    let path = format!("/{}", harness.session);

    for (body, id) in [
        (json!({"id": 1, "method": "ping"}), json!(1)),
        (
            json!({"jsonrpc": "1.0", "id": "a", "method": "ping"}),
            json!("a"),
        ),
        (json!({"jsonrpc": 2.0, "id": 1, "method": "ping"}), json!(1)),
        (json!({"jsonrpc": "2.0", "id": 1}), json!(1)),
        (json!({"jsonrpc": "2.0", "id": 1, "method": 5}), json!(1)),
        (json!({"jsonrpc": "1.0", "method": "ping"}), Value::Null),
        (json!({"jsonrpc": "2.0"}), Value::Null),
        (json!([]), Value::Null),
        (json!("ping"), Value::Null),
    ] {
        let answer = send(&harness.router, Method::POST, &path, &body.to_string()).await;

        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            answer.json(),
            rpc_error(&id, -32600, "invalid request"),
            "{body}"
        );
    }
}

#[tokio::test]
async fn a_body_that_is_no_json_keeps_its_status_where_the_url_or_the_type_is_wrong() {
    let harness = harness();
    let path = format!("/{}", harness.session);

    let other_suffix = send(&harness.router, Method::POST, &format!("{path}/other"), "{").await;
    assert_eq!(other_suffix.status, StatusCode::NOT_FOUND);

    let bearer = format!("Bearer {}", harness.token);
    let request = Request::builder()
        .method(Method::POST)
        .uri(&path)
        .header("host", HOST)
        .header("authorization", &bearer)
        .body(Body::from(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#))
        .unwrap();
    let untyped = harness.router.clone().oneshot(request).await.unwrap();
    assert_eq!(untyped.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

#[tokio::test]
async fn an_unknown_tool_is_an_invalid_params_error_under_200() {
    let harness = harness();

    for name in ["rename_child", "", "superpowers_v7_nothing"] {
        let answer = post(&harness, &call(name, &json!({}))).await;

        assert_eq!(answer.status, StatusCode::OK, "{name}");
        assert_eq!(answer.json(), unknown_tool(name), "{name}");
    }
    let unnamed = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {}});
    assert_eq!(post(&harness, &unnamed).await.json(), unknown_tool(""));
    // Arguments that do not fit a tool the session is offered stay a tool error result.
    let misfit = post(&harness, &call("superpowers_v7_start_task", &json!({}))).await;
    assert_eq!(misfit.json(), tool_result("missing field `n`", true));
}

#[tokio::test]
async fn a_limited_router_answers_only_so_many_requests_at_once() {
    let mut harness = harness_with(Duration::from_secs(5));
    harness.router = limited(harness.router.clone(), 1);
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});

    let waiting = spawn_post(&harness, call("propose_children", &propose_api()));
    let held = next_call(&mut harness)
        .await
        .expect("the call reached the core");
    let router = harness.router.clone();
    let path = format!("/{}", harness.session);
    let mut second =
        tokio::spawn(async move { send(&router, Method::POST, &path, &ping.to_string()).await });

    // The one slot is taken by the call that waits for its answer.
    let early = tokio::time::timeout(Duration::from_millis(150), &mut second).await;
    assert!(early.is_err(), "the second request did not wait");

    held.reply.send(Ok("done".into()));
    assert_eq!(waiting.await.unwrap().json(), tool_result("done", false));
    let answer = tokio::time::timeout(Duration::from_secs(5), second)
        .await
        .expect("the second request was answered once the first was done")
        .unwrap();
    assert_eq!(answer.status, StatusCode::OK);
}

#[tokio::test]
async fn every_catalog_tool_is_served_for_its_roles() {
    let harness = harness();
    harness.html.enable();
    let roles = [
        (ToolRole::Plain, post_plain(&harness, &list()).await),
        (ToolRole::Orchestrator, post(&harness, &list()).await),
        (ToolRole::Child, post_child(&harness, &list()).await),
    ];

    for (role, answer) in roles {
        let orchestrator = role == ToolRole::Orchestrator;
        let mut expected: Vec<String> = partitur_core::tools::offered(role)
            .map(|tool| tool.as_str().to_owned())
            .collect();
        expected.extend(workflow_names(orchestrator));
        let mut served = listed_names(&answer);
        expected.sort();
        served.sort();
        assert_eq!(served, expected, "{role:?}");
        for name in partitur_core::tools::offered(role) {
            let tool = listed(&answer, name.as_str());
            assert_eq!(
                tool["description"],
                name.spec().description_for(role),
                "{role:?} {}",
                name.as_str()
            );
            assert!(!tool["inputSchema"].is_null(), "{role:?} {}", name.as_str());
            assert_ne!(
                parse_tool(name.as_str(), json!({}), role, true).err(),
                Some(Refused::Unknown),
                "{role:?} {}",
                name.as_str()
            );
        }
    }
}

/// `tools/list` for every role, as the server lists it without a widget engine and with
/// one: names, descriptions, schemas and order.
#[test]
fn tools_list_matches_its_snapshot_for_every_role() {
    for (role, without, with) in [
        (
            ToolRole::Plain,
            include_str!("../../tests/fixtures/tools-plain.json"),
            include_str!("../../tests/fixtures/tools-plain-html.json"),
        ),
        (
            ToolRole::Orchestrator,
            include_str!("../../tests/fixtures/tools-orchestrator.json"),
            include_str!("../../tests/fixtures/tools-orchestrator-html.json"),
        ),
        (
            ToolRole::Child,
            include_str!("../../tests/fixtures/tools-child.json"),
            include_str!("../../tests/fixtures/tools-child-html.json"),
        ),
    ] {
        let without: Value = serde_json::from_str(without).unwrap();
        assert_eq!(tools(role, false, None), without, "{role:?}");
        let with: Value = serde_json::from_str(with).unwrap();
        assert_eq!(tools(role, true, None), with, "{role:?} with HTML");
    }
}

fn svg_schema(argument: &str) -> Value {
    json!({
        "type": "object",
        "properties": { argument: { "type": "string" } },
        "required": [argument],
    })
}

#[tokio::test]
async fn show_html_is_listed_only_once_offered() {
    let harness = harness();
    let urls = [
        post_plain(&harness, &list()).await,
        post(&harness, &list()).await,
        post_child(&harness, &list()).await,
    ];
    for answer in &urls {
        let before = listed_names(answer);
        assert!(before.iter().any(|name| name == "show_svg"));
        assert!(!before.iter().any(|name| name == "show_html"));
        // A picture file needs no widget engine.
        assert!(before.iter().any(|name| name == "show_image"));
    }

    harness.html.clone().enable();
    let urls = [
        post_plain(&harness, &list()).await,
        post(&harness, &list()).await,
        post_child(&harness, &list()).await,
    ];
    for answer in &urls {
        let after = listed_names(answer);
        let ask = after.iter().position(|name| name == "ask_user").unwrap();
        assert_eq!(
            after[ask - 3..=ask],
            ["show_svg", "show_html", "show_image", "ask_user"]
        );
        assert_eq!(listed(answer, "show_svg")["inputSchema"], svg_schema("svg"));
        assert_eq!(
            listed(answer, "show_html")["inputSchema"],
            svg_schema("html")
        );
    }
}

#[tokio::test]
async fn show_svg_is_sent_on_as_a_drawing() {
    let mut harness = harness();
    let spawned = spawn_plain_post(&harness, call("show_svg", &json!({"svg": "<svg/>"})));

    let sent = next_call(&mut harness).await.unwrap();
    assert_eq!(
        sent.tool,
        PartiturTool::Show(Drawing {
            kind: DrawingKind::Svg,
            markup: "<svg/>".into(),
        })
    );
    sent.reply.send(Ok("shown to the user".to_owned()));
    let answer = spawned.await.unwrap();
    assert_eq!(answer.json(), tool_result("shown to the user", false));
}

#[tokio::test]
async fn show_image_is_sent_on_with_its_path() {
    let mut harness = harness();
    let spawned = spawn_plain_post(&harness, call("show_image", &json!({"path": "out/a.png"})));

    let sent = next_call(&mut harness).await.unwrap();
    assert_eq!(
        sent.tool,
        PartiturTool::ShowImage {
            path: "out/a.png".into()
        }
    );
    sent.reply.send(Ok("shown to the user".to_owned()));
    let answer = spawned.await.unwrap();
    assert_eq!(answer.json(), tool_result("shown to the user", false));
}

#[tokio::test]
async fn show_html_is_sent_on_as_a_drawing_once_offered() {
    let mut harness = harness();
    harness.html.enable();
    let spawned = spawn_plain_post(&harness, call("show_html", &json!({"html": "<p>hi</p>"})));

    let sent = next_call(&mut harness).await.unwrap();
    assert_eq!(
        sent.tool,
        PartiturTool::Show(Drawing {
            kind: DrawingKind::Html,
            markup: "<p>hi</p>".into(),
        })
    );
    sent.reply.send(Ok("shown to the user".to_owned()));
    spawned.await.unwrap();
}

#[tokio::test]
async fn show_html_without_an_engine_is_refused() {
    let mut harness = harness();

    let answer = post_plain(&harness, &call("show_html", &json!({"html": "<p/>"}))).await;

    assert_eq!(
        answer.json(),
        tool_result("HTML cannot be shown here", true)
    );
    assert!(next_call(&mut harness).await.is_none());
}

#[tokio::test]
async fn malformed_drawing_arguments_are_tool_errors_without_a_call() {
    let mut harness = harness();
    harness.html.enable();

    for (name, arguments) in [
        ("show_svg", json!({})),
        ("show_svg", json!({"svg": 3})),
        ("show_html", json!({"svg": "<svg/>"})),
    ] {
        let answer = post_plain(&harness, &call(name, &arguments)).await;
        assert_eq!(answer.json()["result"]["isError"], true, "{name}");
    }
    assert!(next_call(&mut harness).await.is_none());
}

/// A `show_svg` call whose markup is `bytes` control characters, which JSON escapes to six
/// bytes each, the worst escaping a drawing can have.
fn escaped_drawing(bytes: usize) -> (String, Value) {
    let markup = "\u{1}".repeat(bytes);
    let body = call("show_svg", &json!({ "svg": markup }));
    (markup, body)
}

#[tokio::test]
async fn a_drawing_at_the_limit_reaches_the_core_at_its_worst_escaping() {
    let mut harness = harness();
    let (markup, body) = escaped_drawing(MAX_DRAWING_BYTES);
    assert!(body.to_string().len() > 6 * MAX_DRAWING_BYTES);
    let spawned = spawn_plain_post(&harness, body);

    let sent = next_call(&mut harness).await.unwrap();
    assert_eq!(
        sent.tool,
        PartiturTool::Show(Drawing {
            kind: DrawingKind::Svg,
            markup: markup.into(),
        })
    );
    sent.reply.send(Ok("shown to the user".to_owned()));
    assert_eq!(spawned.await.unwrap().status, StatusCode::OK);
}

#[tokio::test]
async fn a_drawing_with_quotes_at_the_limit_reaches_the_core() {
    let mut harness = harness();
    let markup = format!("<svg>{}</svg>", "\"".repeat(MAX_DRAWING_BYTES - 11));
    assert_eq!(markup.len(), MAX_DRAWING_BYTES);
    let spawned = spawn_plain_post(&harness, call("show_svg", &json!({ "svg": markup })));

    let sent = next_call(&mut harness).await.unwrap();
    assert_eq!(
        sent.tool,
        PartiturTool::Show(Drawing {
            kind: DrawingKind::Svg,
            markup: markup.into(),
        })
    );
    sent.reply.send(Ok("shown to the user".to_owned()));
    assert_eq!(spawned.await.unwrap().status, StatusCode::OK);
}

#[tokio::test]
async fn a_drawing_over_the_limit_reaches_the_core_for_its_answer() {
    let mut harness = harness();
    let (_, body) = escaped_drawing(MAX_DRAWING_BYTES + 1);
    let spawned = spawn_plain_post(&harness, body);

    let sent = next_call(&mut harness).await.unwrap();
    sent.reply.send(Err(TOO_LARGE.to_owned()));
    let answer = spawned.await.unwrap();
    assert_eq!(answer.json(), tool_result(TOO_LARGE, true));
}

#[tokio::test]
async fn a_body_of_exactly_the_body_limit_is_read() {
    let mut harness = harness();
    let path = format!("/{}", harness.session);
    let (_, call) = escaped_drawing(MAX_DRAWING_BYTES);
    let mut body = call.to_string();
    // Six bytes for each byte of the drawing and 64 KiB for the message around it.
    let limit = 6 * MAX_DRAWING_BYTES + 64 * 1024;
    assert_eq!(MAX_BODY_BYTES, limit);
    body.push_str(&" ".repeat(limit - body.len()));
    let router = harness.router.clone();
    let spawned = tokio::spawn(async move { send(&router, Method::POST, &path, &body).await });

    let sent = next_call(&mut harness).await.unwrap();
    sent.reply.send(Ok("shown to the user".to_owned()));
    assert_eq!(spawned.await.unwrap().status, StatusCode::OK);
}

#[tokio::test]
async fn a_body_over_the_body_limit_is_refused_with_413() {
    let mut harness = harness();
    let path = format!("/{}", harness.session);
    let body = " ".repeat(MAX_BODY_BYTES + 1);

    let answer = send(&harness.router, Method::POST, &path, &body).await;

    assert_eq!(answer.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(next_call(&mut harness).await.is_none());
}

#[tokio::test]
async fn a_sessions_note_follows_the_proposal_tools_description() {
    let harness = harness();
    harness
        .notes
        .replace(HashMap::from([(harness.session.clone(), "N".to_owned())]));
    let description = |tool: ToolName, role| tool.spec().description_for(role).to_owned();

    let plain = post_plain(&harness, &list()).await;
    let orchestrator = post(&harness, &list()).await;
    let other = Harness {
        session: SessionId::new(),
        ..harness
    };
    let another = post_plain(&other, &list()).await;

    assert_eq!(
        listed(&plain, "propose_session")["description"],
        format!(
            "{}\n\nN",
            description(ToolName::ProposeSession, ToolRole::Plain)
        )
    );
    assert_eq!(
        listed(&orchestrator, "propose_children")["description"],
        format!(
            "{}\n\nN",
            description(ToolName::ProposeChildren, ToolRole::Orchestrator)
        )
    );
    assert_eq!(
        listed(&plain, "list_sessions")["description"],
        description(ToolName::ListSessions, ToolRole::Plain)
    );
    assert_eq!(
        listed(&orchestrator, "send_to_child")["description"],
        description(ToolName::SendToChild, ToolRole::Orchestrator)
    );
    assert_eq!(
        listed(&another, "propose_session")["description"],
        description(ToolName::ProposeSession, ToolRole::Plain)
    );
}

const PING: &str = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;

/// The headers of a request to the server's own host that carries no token.
const BARE: [(&str, &str); 1] = [("host", HOST)];

#[tokio::test]
async fn a_call_without_its_token_is_answered_401() {
    let harness = harness();
    let path = format!("/{}", harness.session);

    let answer = send_raw(&harness.router, Method::POST, &path, &BARE, PING).await;

    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
    assert_eq!(answer.www_authenticate.as_deref(), Some("Bearer"));
    assert!(answer.body.is_empty());
}

#[tokio::test]
async fn a_foreign_host_and_an_origin_are_answered_403() {
    let harness = harness();
    let path = format!("/{}/{}", harness.session, harness.token);

    let foreign = send_raw(
        &harness.router,
        Method::POST,
        &path,
        &[("host", "evil.example")],
        PING,
    )
    .await;
    assert_eq!(foreign.status, StatusCode::FORBIDDEN);
    assert_eq!(foreign.www_authenticate, None);
    assert!(foreign.body.is_empty());

    let browser = send_raw(
        &harness.router,
        Method::POST,
        &path,
        &[("host", HOST), ("origin", "https://evil.example")],
        PING,
    )
    .await;
    assert_eq!(browser.status, StatusCode::FORBIDDEN);
    assert_eq!(browser.www_authenticate, None);
}

#[tokio::test]
async fn a_header_that_is_no_text_still_counts_as_there() {
    let harness = harness();
    let request = |name: header::HeaderName| {
        Request::builder()
            .method(Method::POST)
            .uri(format!("/{}/{}", harness.session, harness.token))
            .header(header::HOST, HOST)
            .header(header::CONTENT_TYPE, "application/json")
            .header(name, &b"\xff"[..])
            .body(Body::from(PING))
            .unwrap()
    };

    let origin = harness
        .router
        .clone()
        .oneshot(request(header::ORIGIN))
        .await
        .unwrap();
    assert_eq!(origin.status(), StatusCode::FORBIDDEN);

    let authorization = harness
        .router
        .clone()
        .oneshot(request(header::AUTHORIZATION))
        .await
        .unwrap();
    assert_eq!(authorization.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn the_token_in_the_url_reaches_each_roles_tools() {
    let harness = harness();
    let list = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;

    for (role, proposes_children, proposes_title) in [
        ("", false, false),
        ("/orchestrator", true, false),
        ("/child", false, true),
    ] {
        let path = format!("/{}{role}/{}", harness.session, harness.token);
        let answer = send_raw(&harness.router, Method::POST, &path, &BARE, list).await;

        assert_eq!(answer.status, StatusCode::OK, "{role}");
        let listed = String::from_utf8(answer.body).unwrap();
        assert!(listed.contains("\"list_sessions\""), "{role}: {listed}");
        assert_eq!(
            listed.contains("\"propose_children\""),
            proposes_children,
            "{role}"
        );
        assert_eq!(
            listed.contains("\"propose_title\""),
            proposes_title,
            "{role}"
        );
    }
}

#[tokio::test]
async fn a_get_and_an_unknown_path_are_refused_before_they_are_looked_at() {
    let harness = harness();

    let get = send_raw(
        &harness.router,
        Method::GET,
        &format!("/{}", harness.session),
        &BARE,
        "",
    )
    .await;
    assert_eq!(get.status, StatusCode::UNAUTHORIZED);

    let unknown = send_raw(
        &harness.router,
        Method::POST,
        "/nowhere/at/all",
        &BARE,
        PING,
    )
    .await;
    assert_eq!(unknown.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_no_token_refusal_reaches_no_tool() {
    let mut harness = harness();
    let call = call("list_sessions", &json!({})).to_string();
    let path = format!("/{}", harness.session);

    let answer = send_raw(&harness.router, Method::POST, &path, &BARE, &call).await;

    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
    assert!(harness.calls.try_recv().is_err(), "a call was handed on");
}

#[tokio::test]
async fn a_last_segment_that_is_not_the_token_is_no_route_even_with_the_header() {
    let harness = harness();
    let wrong = "0".repeat(64);

    for role in ["", "/orchestrator", "/child"] {
        let path = format!("/{}{role}/{wrong}", harness.session);
        let answer = send(&harness.router, Method::POST, &path, PING).await;

        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{role}");
    }
}
