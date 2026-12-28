//! Drives the real [`AcpBackend`] through the [`Backend`] port against the scripted
//! `fake-agent` binary, one adapter process per session, and checks the events it reports.

#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use partitur_core::testing::at;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use partitur_backend_acp::{AcpBackend, AcpConfig, AcpError, Resolution, ThinkingDisplay};
use partitur_core::ToolEndpoints;
use partitur_core::{
    AgentUpdate, Backend, BackendError, BackendEvent, BackendId, BackendSessionId, ConfigCategory,
    ConfigChoice, ConfigId, ConfigOption, ConfigValueId, ModuleEvent, OrchestratorTool,
    PROPOSAL_RECORDED, PermissionAnswer, PermissionId, PermissionKind, PermissionOption,
    PermissionOptionId, PromptContent, ProposedChild, Rejection, RepositoryId, RequestId,
    SessionFailure, SessionId, SessionSetup, StopReason, SuperpowersV7Event, ToolCall, ToolCallId,
    ToolContent, ToolKind, ToolRole, ToolStatus, Widget, WidgetSlot,
};
use partitur_mcp::{SessionEndpoints, ToolServer};
use tokio::runtime::Runtime;
use tokio::time::timeout;

/// How long a test waits for the next event before it fails instead of hanging.
const WAIT: Duration = Duration::from_secs(5);
/// How long the cancel test waits: the slow turn only ends by itself after five seconds.
const SLOW_WAIT: Duration = Duration::from_secs(10);
/// How long the real adapter gets per event: it may have to be downloaded first.
const E2E_WAIT: Duration = Duration::from_secs(120);
/// How long shutdown waits for sessions before abandoning them (the runtime's grace period).
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);
/// The variable the fake agent's `env` script reports in the session ids it hands out.
const MARK_VAR: &str = "PARTITUR_FAKE_MARK";
/// The variable naming the file the fake agent logs the methods of its untyped requests to.
const LOG_VAR: &str = "PARTITUR_FAKE_LOG";

/// A running backend and the events it reported, beside the tool server its orchestrator
/// sessions call and the calls that server received.
struct Fake {
    backend: AcpBackend,
    events: UnboundedReceiver<BackendEvent>,
    tool_calls: UnboundedReceiver<ToolCall>,
    /// What the tool server answered itself.
    reports: UnboundedReceiver<BackendEvent>,
    /// Where the tool server's sessions reach it.
    endpoints: SessionEndpoints,
    waiter: Runtime,
}

impl Fake {
    /// Starts a backend whose only adapter, [`claude`], is the fake agent playing `script`.
    fn start(script: &str) -> Self {
        Self::with(only_claude(fake_agent(script, Vec::new())))
    }

    /// Starts a backend serving every adapter in `backends`, its sessions opened with the URL
    /// of their role on a tool server of their own.
    fn with(backends: HashMap<BackendId, AcpConfig>) -> Self {
        Self::started_by(|tool_url, tools| AcpBackend::start(backends, tool_url, tools))
    }

    /// Starts a backend whose adapters are the ones `resolve` returns, its sessions opened
    /// like those of [`Fake::with`].
    fn resolving(resolve: impl FnOnce() -> Resolution + Send + 'static) -> Self {
        Self::started_by(|tool_url, tools| {
            let (events_sender, events) = futures::channel::mpsc::unbounded();
            AcpBackend::start_deferred(resolve, tool_url, tools, events_sender)
                .map(|backend| (backend, events))
        })
    }

    /// Starts the backend with `start`, handing it the URL lookup of a tool server of its
    /// own.
    fn started_by(
        start: impl FnOnce(
            SessionEndpoints,
            ToolServer,
        ) -> Result<(AcpBackend, UnboundedReceiver<BackendEvent>), AcpError>,
    ) -> Self {
        let (report_sender, reports) = futures::channel::mpsc::unbounded();
        let (call_sender, tool_calls) = futures::channel::mpsc::unbounded();
        let tool_server =
            ToolServer::start(report_sender, call_sender).expect("the tool server starts");
        let endpoints = tool_server.endpoints();
        let (backend, events) = start(endpoints.clone(), tool_server).expect("the backend starts");
        let waiter = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("the waiting runtime builds");
        Self {
            backend,
            events,
            tool_calls,
            reports,
            endpoints,
            waiter,
        }
    }

    /// The next event, failing the test when none arrives within [`WAIT`].
    fn next(&mut self) -> BackendEvent {
        self.next_within(WAIT)
    }

    fn next_within(&mut self, wait: Duration) -> BackendEvent {
        wait_for(&self.waiter, &mut self.events, wait).expect("the backend is still running")
    }

    /// The next call the tool server received, failing the test when none arrives within
    /// [`WAIT`].
    fn next_call(&mut self) -> ToolCall {
        wait_for(&self.waiter, &mut self.tool_calls, WAIT).expect("the tool server is running")
    }

    /// The next `count` events.
    fn take(&mut self, count: usize) -> Vec<BackendEvent> {
        (0..count).map(|_| self.next()).collect()
    }

    /// Creates a session and checks that it was reported with the fake's id and config.
    fn create(&mut self) -> SessionId {
        self.create_as(ToolRole::Plain)
    }

    /// Creates a session in `role` and checks that it was reported with the fake's id and
    /// config.
    fn create_as(&mut self, role: ToolRole) -> SessionId {
        self.create_with(SessionSetup::for_role(role))
    }

    /// Creates a session with `setup` and checks that it was reported with the fake's id and
    /// config.
    fn create_with(&mut self, setup: SessionSetup) -> SessionId {
        let session = SessionId::new();
        self.backend
            .new_session(RequestId(1), session.clone(), &claude(), &at(cwd()), setup)
            .expect("the create is queued");
        assert_eq!(
            self.next(),
            BackendEvent::SessionCreated {
                request: RequestId(1),
                session: session.clone(),
                backend_session: BackendSessionId::new("fake-1"),
                config: fake_config("sonnet", "high"),
            }
        );
        session
    }

    /// Opens `session` on `backend` with `request` and checks that it was reported with
    /// `backend_session` as its id.
    fn create_on(
        &mut self,
        request: RequestId,
        session: &SessionId,
        backend: &BackendId,
        backend_session: &str,
    ) {
        self.backend
            .new_session(
                request,
                session.clone(),
                backend,
                &at(cwd()),
                SessionSetup::for_role(ToolRole::Plain),
            )
            .expect("the create is queued");
        assert_eq!(
            self.next(),
            BackendEvent::SessionCreated {
                request,
                session: session.clone(),
                backend_session: BackendSessionId::new(backend_session),
                config: fake_config("sonnet", "high"),
            }
        );
    }

    fn prompt(&self, session: &SessionId) {
        self.backend
            .prompt(session.clone(), vec![PromptContent::Text("hi".to_owned())])
            .expect("the prompt is queued");
    }
}

/// The next item, or `None` once the channel closed; fails the test when neither happens
/// within `wait`.
fn wait_for<T>(waiter: &Runtime, events: &mut UnboundedReceiver<T>, wait: Duration) -> Option<T> {
    waiter
        .block_on(async { timeout(wait, events.next()).await })
        .expect("an event arrives within the timeout")
}

/// The backend most tests open their sessions on, the only one [`Fake::start`] configures.
fn claude() -> BackendId {
    backend("claude")
}

fn backend(id: &str) -> BackendId {
    BackendId::try_from(id).expect("a valid backend id")
}

/// The fake agent playing `script`, with `env` added to its environment.
fn fake_agent(script: &str, env: Vec<(String, String)>) -> AcpConfig {
    AcpConfig {
        command: PathBuf::from(env!("CARGO_BIN_EXE_fake-agent")),
        args: vec![script.to_owned()],
        env,
        thinking_display: ThinkingDisplay::Summarized,
        instructions_dir: None,
        agent: None,
    }
}

/// The fake agent's `env` script, whose sessions are called `fake-{mark}`.
fn marked(mark: &str) -> AcpConfig {
    fake_agent("env", vec![(MARK_VAR.to_owned(), mark.to_owned())])
}

/// A backend map with `config` as the only adapter, under [`claude`].
fn only_claude(config: AcpConfig) -> HashMap<BackendId, AcpConfig> {
    HashMap::from([(claude(), config)])
}

/// Backends `a` and `b`, the `env` script marked with their own id.
fn a_and_b() -> HashMap<BackendId, AcpConfig> {
    HashMap::from([(backend("a"), marked("a")), (backend("b"), marked("b"))])
}

/// The directory sessions are opened in; the fake agent ignores it.
fn cwd() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn update(session: &SessionId, update: AgentUpdate) -> BackendEvent {
    BackendEvent::Update {
        session: session.clone(),
        update,
    }
}

/// The fake agent's config with `model` and `effort` as the current values, in the
/// `default` mode Partitur switched it to.
fn fake_config(model: &str, effort: &str) -> Vec<ConfigOption> {
    let mut config = modeless_config(model, effort);
    config.push(ConfigOption {
        id: ConfigId::new("mode"),
        name: "Mode".to_owned(),
        category: ConfigCategory::Mode,
        current: ConfigValueId::new("default"),
        choices: vec![choice("default", "Default"), choice("auto", "Auto")],
    });
    config
}

/// The config of the fake agent's `modeless` script, with `model` and `effort` as the
/// current values.
fn modeless_config(model: &str, effort: &str) -> Vec<ConfigOption> {
    vec![
        ConfigOption {
            id: ConfigId::new("model"),
            name: "Model".to_owned(),
            category: ConfigCategory::Model,
            current: ConfigValueId::new(model),
            choices: vec![choice("sonnet", "Sonnet"), choice("opus", "Opus")],
        },
        ConfigOption {
            id: ConfigId::new("effort"),
            name: "Effort".to_owned(),
            category: ConfigCategory::Effort,
            current: ConfigValueId::new(effort),
            choices: vec![choice("low", "Low"), choice("high", "High")],
        },
    ]
}

fn choice(id: &str, name: &str) -> ConfigChoice {
    ConfigChoice {
        id: ConfigValueId::new(id),
        name: name.to_owned(),
    }
}

/// The updates of the fake's turn before its tool call, from the start of its work on.
fn opening(session: &SessionId) -> Vec<BackendEvent> {
    vec![
        update(session, AgentUpdate::TurnStarted),
        update(session, AgentUpdate::AgentThought("thinking…".to_owned())),
        update(session, AgentUpdate::AgentText("Hello ".to_owned())),
        update(session, AgentUpdate::AgentText("world".to_owned())),
    ]
}

/// The updates of the fake's turn from its tool call on, the call ending with `status` and
/// `output`.
fn closing(session: &SessionId, status: ToolStatus, output: &str) -> Vec<BackendEvent> {
    vec![
        update(
            session,
            AgentUpdate::ToolCall {
                id: ToolCallId::new("t1"),
                title: "Read README.md".to_owned(),
                kind: ToolKind::Read,
                status: ToolStatus::Pending,
                content: Vec::new(),
                locations: Vec::new(),
                raw_input: None,
                call_result: None,
                widget: None,
            },
        ),
        update(
            session,
            AgentUpdate::ToolCallUpdate {
                id: ToolCallId::new("t1"),
                title: None,
                kind: None,
                status: Some(status),
                content: Some(vec![ToolContent::Text(output.to_owned())]),
                raw_output: None,
                raw_input: None,
                call_result: None,
                widget: None,
            },
        ),
        update(
            session,
            AgentUpdate::Usage {
                used: 10,
                size: 1000,
            },
        ),
        update(session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
    ]
}

/// The permission request the `asks` script sends; it is the session's first.
fn permission_request(session: &SessionId, id: u64) -> BackendEvent {
    ask(session, id, ToolKind::Read, None)
}

/// A permission request of the `asks` scripts, naming `command`.
fn ask(session: &SessionId, id: u64, kind: ToolKind, command: Option<&str>) -> BackendEvent {
    update(
        session,
        AgentUpdate::PermissionRequested {
            id: PermissionId(id),
            tool_call_id: ToolCallId::new("t1"),
            title: "Read README.md".to_owned(),
            kind,
            options: vec![
                PermissionOption {
                    id: PermissionOptionId::new("allow-once"),
                    name: "Allow".to_owned(),
                    kind: PermissionKind::AllowOnce,
                },
                PermissionOption {
                    id: PermissionOptionId::new("reject"),
                    name: "Reject".to_owned(),
                    kind: PermissionKind::RejectOnce,
                },
            ],
            name: None,
            locations: Vec::new(),
            partitur_tool: false,
            command: command.map(str::to_owned),
        },
    )
}

/// Runs a turn of the `asks` script, answers its permission request with `answer` and
/// checks that the tool call ends with `status` and `output`.
fn answer_permission(answer: Option<&str>, status: ToolStatus, output: &str) {
    let answer = answer.map(PermissionOptionId::new).into();
    answer_in(Fake::start("asks"), answer, status, output);
}

/// Does what [`answer_permission`] does with `fake`, an agent playing `asks`.
fn answer_in(mut fake: Fake, answer: PermissionAnswer, status: ToolStatus, output: &str) {
    let session = fake.create();
    fake.prompt(&session);
    let mut expected = opening(&session);
    expected.push(permission_request(&session, 0));
    assert_eq!(fake.take(expected.len()), expected);

    fake.backend
        .respond_permission(session.clone(), PermissionId(0), answer)
        .expect("the answer is queued");
    let expected = closing(&session, status, output);
    assert_eq!(fake.take(expected.len()), expected);
}

#[test]
fn permission_ids_are_unique_across_the_sessions_of_one_backend() {
    let mut fake = Fake::start("asks");
    let first = fake.create();
    fake.prompt(&first);
    let mut expected = opening(&first);
    expected.push(permission_request(&first, 0));
    assert_eq!(fake.take(expected.len()), expected);

    let second = fake.create();
    fake.prompt(&second);
    let mut expected = opening(&second);
    expected.push(permission_request(&second, 1));
    assert_eq!(fake.take(expected.len()), expected);
}

#[test]
fn an_open_sent_before_the_backends_resolve_runs_once_they_do() {
    let (release, released) = std::sync::mpsc::channel::<()>();
    let mut fake = Fake::resolving(move || {
        released.recv().expect("the test releases the resolution");
        HashMap::from([(claude(), Ok(fake_agent("happy", Vec::new())))])
    });
    let session = SessionId::new();
    fake.backend
        .new_session(
            RequestId(1),
            session.clone(),
            &claude(),
            &at(cwd()),
            SessionSetup::for_role(ToolRole::Plain),
        )
        .expect("the create is queued");
    let early = fake
        .waiter
        .block_on(async { timeout(Duration::from_millis(200), fake.events.next()).await });
    assert!(early.is_err(), "an event before the resolution: {early:?}");
    release.send(()).expect("the resolver waits");
    assert_eq!(
        fake.next(),
        BackendEvent::SessionCreated {
            request: RequestId(1),
            session,
            backend_session: BackendSessionId::new("fake-1"),
            config: fake_config("sonnet", "high"),
        }
    );
}

#[test]
fn session_starts_in_default_mode() {
    let mut fake = Fake::start("happy");
    // `create` checks the reported id and the config the mode switch announced (effort
    // `high`, mode `default`), which replaced the one in the create response (effort `low`,
    // mode `auto`). The fake agent refuses any other mode, which would fail the create.
    let session = fake.create();
    assert_eq!(
        fake.backend.cancel(session.clone()),
        Ok(()),
        "the created session is live"
    );
}

#[test]
fn a_session_without_modes_is_reported_without_a_mode_switch_and_with_a_notice() {
    let mut fake = Fake::start("modeless");
    let session = SessionId::new();
    fake.backend
        .new_session(
            RequestId(6),
            session.clone(),
            &claude(),
            &at(cwd()),
            SessionSetup::for_role(ToolRole::Plain),
        )
        .expect("the create is queued");
    // A mode switch would have announced effort `high`.
    assert_eq!(
        fake.take(2),
        [
            BackendEvent::SessionCreated {
                request: RequestId(6),
                session: session.clone(),
                backend_session: BackendSessionId::new("fake-1"),
                config: modeless_config("sonnet", "low"),
            },
            update(
                &session,
                AgentUpdate::Notice(
                    "this agent offers no default (ask) mode; permissions follow the agent's \
                     own policy"
                        .to_owned()
                )
            ),
        ]
    );
}

/// The events of one whole turn of the fake's `happy` script.
fn whole_turn(session: &SessionId) -> Vec<BackendEvent> {
    let mut expected = opening(session);
    expected.extend(closing(session, ToolStatus::Completed, "ok"));
    expected
}

#[test]
fn prompted_turn_ends_on_idle() {
    let mut fake = Fake::start("happy");
    let session = fake.create();
    fake.prompt(&session);
    let expected = whole_turn(&session);
    assert_eq!(fake.take(expected.len()), expected);
    // The next event answers a later command: the turn ended exactly once.
    fake.backend
        .set_config(
            session.clone(),
            &ConfigId::new("model"),
            &ConfigValueId::new("opus"),
        )
        .expect("the change is queued");
    assert_eq!(
        fake.next(),
        update(
            &session,
            AgentUpdate::ConfigOptions(fake_config("opus", "high"))
        )
    );
}

#[test]
fn agent_started_cycle_is_reported() {
    let mut fake = Fake::start("continues");
    let session = fake.create();
    fake.prompt(&session);
    let mut expected = whole_turn(&session);
    // The `idle` that only says the background work ended reports nothing.
    expected.extend([
        update(&session, AgentUpdate::TurnStarted),
        update(
            &session,
            AgentUpdate::AgentText("background done".to_owned()),
        ),
        update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
    ]);
    assert_eq!(fake.take(expected.len()), expected);
}

#[test]
fn running_background_work_is_reported_around_the_turn_end() {
    let mut fake = Fake::start("subagent-runs");
    let session = fake.create();
    fake.prompt(&session);
    // The list names a subagent and a command, and both count. The turn-ending `idle`
    // repeats the list, which changes nothing, and the subagent's own list is not the
    // session's.
    let expected = vec![
        update(&session, AgentUpdate::TurnStarted),
        update(&session, AgentUpdate::RunningBackground(2)),
        update(&session, AgentUpdate::AgentText("main done".to_owned())),
        update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
        update(&session, AgentUpdate::RunningBackground(0)),
    ];
    assert_eq!(fake.take(expected.len()), expected);
}

#[test]
fn stop_cancels_the_listed_subagents() {
    let mut fake = Fake::start("subagent-waits");
    let session = fake.create();
    fake.prompt(&session);
    let ended = vec![
        update(&session, AgentUpdate::TurnStarted),
        update(&session, AgentUpdate::RunningBackground(1)),
        update(&session, AgentUpdate::AgentText("main done".to_owned())),
        update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
    ];
    assert_eq!(fake.take(ended.len()), ended);
    // The turn is over, but the subagent it left running is stopped with the session: the
    // session's own cancel spares it, the cancel naming it stops it.
    fake.backend
        .cancel(session.clone())
        .expect("the cancel is queued");
    let stopped = vec![
        update(
            &session,
            AgentUpdate::AgentText("subagent spared".to_owned()),
        ),
        update(&session, AgentUpdate::RunningBackground(0)),
    ];
    assert_eq!(fake.take(stopped.len()), stopped);
}

#[test]
fn foreign_session_state_is_ignored() {
    // The subagent's own turn would start and end this one early, before its text.
    let mut fake = Fake::start("subagent");
    let session = fake.create();
    fake.prompt(&session);
    let expected = whole_turn(&session);
    assert_eq!(fake.take(expected.len()), expected);
}

#[test]
fn prompt_cancelled_before_insertion_ends_turn_cancelled() {
    let mut fake = Fake::start("prompt-cancelled");
    let session = fake.create();
    fake.prompt(&session);
    assert_eq!(
        fake.next(),
        update(&session, AgentUpdate::TurnEnded(StopReason::Cancelled))
    );
}

#[test]
fn a_permission_request_arrives_and_the_answer_completes_the_tool_call() {
    answer_permission(Some("allow-once"), ToolStatus::Completed, "ok");
}

#[test]
fn a_permission_request_carries_its_command() {
    let mut fake = Fake::start("asks-to-run");
    let session = fake.create();
    fake.prompt(&session);
    let mut expected = opening(&session);
    expected.push(ask(
        &session,
        0,
        ToolKind::Execute,
        Some("gh issue view 12"),
    ));
    assert_eq!(fake.take(expected.len()), expected);
}

#[test]
fn a_rejected_permission_fails_the_tool_call() {
    answer_permission(Some("reject"), ToolStatus::Failed, "reject");
}

#[test]
fn a_cancelled_permission_fails_the_tool_call() {
    answer_permission(None, ToolStatus::Failed, "cancelled");
}

/// The answer that rejects a request of the `asks` script by a rule of Partitur, with `option`.
fn rejected_by_rule(option: Option<&str>) -> PermissionAnswer {
    PermissionAnswer::Rejected {
        option: option.map(PermissionOptionId::new),
        rejection: Rejection::by_rule(),
    }
}

#[test]
fn claude_codes_adapter_is_told_why_partitur_rejected_a_call() {
    let reason = Rejection::by_rule();
    for (option, picked) in [(Some("reject"), "reject"), (None, "cancelled")] {
        let output = format!("{picked}\nrejected: {}", reason.as_str());
        let fake = Fake::start("asks");
        answer_in(fake, rejected_by_rule(option), ToolStatus::Failed, &output);
    }
}

#[test]
fn an_agent_that_takes_no_rejection_gets_the_answer_alone() {
    for (option, picked) in [(Some("reject"), "reject"), (None, "cancelled")] {
        let name = (AGENT_NAME_VAR.to_owned(), "Some Agent".to_owned());
        let fake = Fake::with(only_claude(fake_agent("asks", vec![name])));
        answer_in(fake, rejected_by_rule(option), ToolStatus::Failed, picked);
    }
}

#[test]
fn an_answer_to_an_unknown_permission_is_dropped_and_the_session_goes_on() {
    let mut fake = Fake::start("happy");
    let session = fake.create();
    fake.backend
        .respond_permission(
            session.clone(),
            PermissionId(7),
            PermissionAnswer::Chosen(PermissionOptionId::new("allow-once")),
        )
        .expect("the answer is queued");
    fake.prompt(&session);
    let expected = whole_turn(&session);
    assert_eq!(fake.take(expected.len()), expected);
}

#[test]
fn set_config_sends_the_option_and_reports_the_new_options() {
    let mut fake = Fake::start("happy");
    let session = fake.create();
    fake.backend
        .set_config(
            session.clone(),
            &ConfigId::new("model"),
            &ConfigValueId::new("opus"),
        )
        .expect("the change is queued");
    assert_eq!(
        fake.next(),
        update(
            &session,
            AgentUpdate::ConfigOptions(fake_config("opus", "high"))
        )
    );
}

#[test]
fn a_refused_config_change_is_reported_as_rejected() {
    // `opus` is a value the agent accepts for `model`, so only the option decides: the agent
    // changes nothing but `model` and refuses `effort`.
    // A model the agent does not offer is refused as well.
    let mut fake = Fake::start("happy");
    let session = fake.create();
    for (option, value) in [("effort", "opus"), ("model", "haiku")] {
        fake.backend
            .set_config(
                session.clone(),
                &ConfigId::new(option),
                &ConfigValueId::new(value),
            )
            .expect("the change is queued");
        let event = fake.next();
        assert!(
            matches!(
                &event,
                BackendEvent::Update {
                    session: s,
                    update: AgentUpdate::ConfigRejected { option: rejected, value: refused, error },
                } if *s == session
                    && rejected.as_str() == option
                    && refused.as_str() == value
                    && error.contains("refusing")
            ),
            "unexpected event: {event:?}"
        );
    }
}

#[test]
fn a_prompt_refused_during_work_ends_the_turn_once() {
    let mut fake = Fake::start("refused-working");
    let session = fake.create();
    fake.prompt(&session);
    // Whether the refusal or the `idle` arrives first, the `idle` ends the work's turn and
    // the refusal ends nothing more.
    assert_eq!(
        fake.take(2),
        [
            update(&session, AgentUpdate::TurnStarted),
            update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
        ]
    );
    fake.backend
        .set_config(
            session.clone(),
            &ConfigId::new("model"),
            &ConfigValueId::new("opus"),
        )
        .expect("the change is queued");
    assert_eq!(
        fake.next(),
        update(
            &session,
            AgentUpdate::ConfigOptions(fake_config("opus", "high"))
        )
    );
}

#[test]
fn a_prompt_refused_during_work_that_goes_idle_unexplained_fails_once() {
    let mut fake = Fake::start("refused-idles");
    let session = fake.create();
    fake.prompt(&session);
    assert_eq!(fake.next(), update(&session, AgentUpdate::TurnStarted));
    // The cancel makes the agent's work go idle without a stop reason, a full round trip
    // after the refusal; then a turn of the agent's own starts.
    fake.backend
        .cancel(session.clone())
        .expect("the cancel is queued");
    let failed = fake.next();
    assert!(
        matches!(
            &failed,
            BackendEvent::Update { session: s, update: AgentUpdate::Failed(error) }
                if *s == session && error.contains("Authentication required")
        ),
        "unexpected event: {failed:?}"
    );
    assert_eq!(
        fake.take(3),
        [
            update(&session, AgentUpdate::TurnStarted),
            update(&session, AgentUpdate::AgentText("on its own".to_owned())),
            update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
        ]
    );
}

#[test]
fn resume_replays_and_drops_history() {
    let mut fake = Fake::start("happy");
    let session = SessionId::new();
    fake.backend
        .load_session(
            RequestId(2),
            session.clone(),
            &claude(),
            &BackendSessionId::new("fake-1"),
            &at(cwd()),
            SessionSetup::for_role(ToolRole::Plain),
        )
        .expect("the load is queued");
    assert_eq!(
        fake.next(),
        BackendEvent::SessionLoaded {
            request: RequestId(2),
            session: session.clone(),
            config: fake_config("sonnet", "high"),
        }
    );

    // The replayed turn would arrive first if it had been forwarded, and a replayed state
    // would hide the start of the next turn.
    fake.prompt(&session);
    let expected = whole_turn(&session);
    assert_eq!(fake.take(expected.len()), expected);
}

#[test]
fn a_failing_load_reports_request_failed() {
    let mut fake = Fake::start("load-fails");
    let session = SessionId::new();
    fake.backend
        .load_session(
            RequestId(3),
            session.clone(),
            &claude(),
            &BackendSessionId::new("gone"),
            &at(cwd()),
            SessionSetup::for_role(ToolRole::Plain),
        )
        .expect("the load is queued");
    let event = fake.next();
    assert!(
        matches!(
            &event,
            BackendEvent::RequestFailed {
                request: RequestId(3),
                session: s,
                error: SessionFailure::RequestFailed(error),
            } if *s == session && error.contains("no session gone")
        ),
        "unexpected event: {event:?}"
    );
    assert_eq!(
        fake.backend.cancel(session.clone()),
        Err(BackendError::UnknownSession(session))
    );
}

#[test]
fn prompt_rejected_fails_turn() {
    let mut fake = Fake::start("prompt-fails");
    let session = fake.create();
    // The second turn fails like the first, with no `SessionClosed` in between: the
    // session stays open after a failed turn.
    for _ in 0..2 {
        fake.prompt(&session);
        let event = fake.next();
        assert!(
            matches!(
                &event,
                BackendEvent::Update { session: s, update: AgentUpdate::Failed(error) }
                    if *s == session && error.contains("Authentication required")
            ),
            "unexpected event: {event:?}"
        );
    }
}

#[test]
fn a_dying_agent_reports_request_failed_for_the_create() {
    let mut fake = Fake::start("dies");
    let session = SessionId::new();
    fake.backend
        .new_session(
            RequestId(4),
            session.clone(),
            &claude(),
            &at(cwd()),
            SessionSetup::for_role(ToolRole::Plain),
        )
        .expect("the create is queued");
    let event = fake.next();
    assert!(
        matches!(
            &event,
            BackendEvent::RequestFailed {
                request: RequestId(4),
                session: s,
                // Dying in the middle of the create, the agent fails that request.
                error: SessionFailure::RequestFailed(_),
            } if *s == session
        ),
        "unexpected event: {event:?}"
    );
    assert_eq!(
        fake.backend.cancel(session.clone()),
        Err(BackendError::UnknownSession(session))
    );
}

#[test]
fn a_create_refused_for_want_of_a_login_asks_for_one() {
    let mut fake = Fake::start("new-needs-auth");
    let session = SessionId::new();
    fake.backend
        .new_session(
            RequestId(4),
            session.clone(),
            &claude(),
            &at(cwd()),
            SessionSetup::for_role(ToolRole::Plain),
        )
        .expect("the create is queued");
    let event = fake.next();
    assert!(
        matches!(
            &event,
            BackendEvent::RequestFailed {
                request: RequestId(4),
                session: s,
                error: SessionFailure::AuthRequired(error),
            } if *s == session && error.contains("Authentication required")
        ),
        "unexpected event: {event:?}"
    );
}

#[test]
fn an_agent_that_exits_after_the_report_closes_the_session() {
    let mut fake = Fake::start("dies-later");
    let session = fake.create();
    fake.prompt(&session);
    assert_eq!(
        fake.take(2),
        [
            update(&session, AgentUpdate::TurnStarted),
            update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
        ]
    );
    assert_eq!(
        fake.next(),
        BackendEvent::SessionClosed {
            session: session.clone(),
            error: SessionFailure::AgentExited,
        }
    );
    assert_eq!(
        fake.backend.cancel(session.clone()),
        Err(BackendError::UnknownSession(session))
    );
}

#[test]
fn cancel_ends_the_turn_with_cancelled() {
    let mut fake = Fake::start("slow");
    let session = fake.create();
    fake.prompt(&session);
    assert_eq!(
        fake.take(2),
        [
            update(&session, AgentUpdate::TurnStarted),
            update(&session, AgentUpdate::AgentText("working…".to_owned())),
        ]
    );
    let started = Instant::now();
    fake.backend
        .cancel(session.clone())
        .expect("the cancel is queued");
    assert_eq!(
        fake.next_within(SLOW_WAIT),
        update(&session, AgentUpdate::TurnEnded(StopReason::Cancelled))
    );
    assert!(
        started.elapsed() < WAIT,
        "the turn ended on the cancel, not on its own"
    );
}

#[test]
fn shutdown_abandons_an_agent_that_never_answers() {
    // The session never gets past `initialize`, so its connection cannot notice that
    // shutdown closed its commands, and the agent outlives the grace period.
    let fake = Fake::start("hangs");
    fake.backend
        .new_session(
            RequestId(5),
            SessionId::new(),
            &claude(),
            &at(cwd()),
            SessionSetup::for_role(ToolRole::Plain),
        )
        .expect("the create is queued");
    let Fake {
        backend,
        mut events,
        waiter,
        ..
    } = fake;

    let started = Instant::now();
    backend.shutdown();
    let waited = started.elapsed();
    assert!(
        waited >= SHUTDOWN_GRACE,
        "shutdown returned after {waited:?}"
    );
    assert!(
        waited < SHUTDOWN_GRACE + WAIT,
        "shutdown returned after {waited:?}"
    );
    assert_eq!(
        wait_for(&waiter, &mut events, WAIT),
        None,
        "an abandoned session reports nothing"
    );
}

#[test]
fn two_backends_spawn_with_their_own_environments() {
    let mut fake = Fake::with(a_and_b());
    fake.create_on(RequestId(1), &SessionId::new(), &backend("a"), "fake-a");
    fake.create_on(RequestId(2), &SessionId::new(), &backend("b"), "fake-b");
}

/// The event failing `request` for `session`, opened on `backend`, which is not configured.
fn not_configured(request: RequestId, session: &SessionId, backend: &str) -> BackendEvent {
    BackendEvent::RequestFailed {
        request,
        session: session.clone(),
        error: SessionFailure::Unresolved(format!("backend {backend} is not configured")),
    }
}

/// A resolution of the backends in `configs`, each resolved.
fn resolved(configs: impl IntoIterator<Item = (&'static str, AcpConfig)>) -> Resolution {
    configs
        .into_iter()
        .map(|(id, config)| (backend(id), Ok(config)))
        .collect()
}

#[test]
fn a_session_opened_after_a_reconfigure_uses_the_new_config() {
    let mut fake = Fake::with(HashMap::from([(backend("a"), marked("old"))]));
    fake.create_on(RequestId(1), &SessionId::new(), &backend("a"), "fake-old");
    fake.backend
        .reconfigurer()
        .reconfigure(resolved([("a", marked("new"))]));
    fake.create_on(RequestId(2), &SessionId::new(), &backend("a"), "fake-new");
}

#[test]
fn a_running_session_keeps_its_adapter_across_a_reconfigure() {
    let mut fake = Fake::with(HashMap::from([(backend("a"), marked("a"))]));
    let running = SessionId::new();
    fake.create_on(RequestId(1), &running, &backend("a"), "fake-a");
    fake.backend
        .reconfigurer()
        .reconfigure(resolved([("b", marked("b"))]));
    fake.prompt(&running);
    let expected = whole_turn(&running);
    assert_eq!(fake.take(expected.len()), expected);

    let later = SessionId::new();
    fake.backend
        .new_session(
            RequestId(2),
            later.clone(),
            &backend("a"),
            &at(cwd()),
            SessionSetup::for_role(ToolRole::Plain),
        )
        .expect("the create is queued");
    assert_eq!(fake.next(), not_configured(RequestId(2), &later, "a"));
    fake.create_on(RequestId(3), &later, &backend("b"), "fake-b");
}

#[test]
fn a_reconfigure_before_the_deferred_resolution_wins() {
    let (release, released) = std::sync::mpsc::channel::<()>();
    let mut fake = Fake::resolving(move || {
        released.recv().expect("the test releases the resolution");
        resolved([("a", marked("a"))])
    });
    fake.backend
        .reconfigurer()
        .reconfigure(resolved([("b", marked("b"))]));
    fake.create_on(RequestId(1), &SessionId::new(), &backend("b"), "fake-b");

    release.send(()).expect("the resolver waits");
    // Gives the late resolution time to reach the runtime, which must ignore it.
    std::thread::sleep(Duration::from_millis(200));
    let session = SessionId::new();
    fake.backend
        .new_session(
            RequestId(2),
            session.clone(),
            &backend("a"),
            &at(cwd()),
            SessionSetup::for_role(ToolRole::Plain),
        )
        .expect("the create is queued");
    assert_eq!(fake.next(), not_configured(RequestId(2), &session, "a"));
    fake.create_on(RequestId(3), &SessionId::new(), &backend("b"), "fake-b");
}

#[test]
fn an_instructions_folder_a_reconfigure_cannot_write_is_noticed() {
    let (dir, blocker) = unwritable_dir();
    let mut fake = Fake::start("happy");
    let mut agent = fake_agent("happy", Vec::new());
    agent.instructions_dir = Some(dir);
    fake.backend
        .reconfigurer()
        .reconfigure(resolved([("claude", agent)]));
    let session = fake.create();
    assert_eq!(
        fake.next(),
        update(
            &session,
            AgentUpdate::Notice(UNINSTRUCTED_NOTICE.to_owned())
        )
    );
    std::fs::remove_file(blocker).expect("the blocker is removed");
}

#[test]
fn an_unknown_backend_id_fails_the_request() {
    let mut fake = Fake::start("env");
    let session = SessionId::new();
    let missing = backend("missing");
    fake.backend
        .new_session(
            RequestId(7),
            session.clone(),
            &missing,
            &at(cwd()),
            SessionSetup::for_role(ToolRole::Plain),
        )
        .expect("the create is queued");
    fake.backend
        .load_session(
            RequestId(8),
            session.clone(),
            &missing,
            &BackendSessionId::new("fake-1"),
            &at(cwd()),
            SessionSetup::for_role(ToolRole::Plain),
        )
        .expect("the load is queued");
    let failed = |request| BackendEvent::RequestFailed {
        request,
        session: session.clone(),
        error: SessionFailure::Unresolved("backend missing is not configured".to_owned()),
    };
    assert_eq!(fake.take(2), [failed(RequestId(7)), failed(RequestId(8))]);
    assert_eq!(
        fake.backend.cancel(session.clone()),
        Err(BackendError::UnknownSession(session.clone()))
    );
    // The configured backend still opens the session; unmarked, `env` names it so.
    fake.create_on(RequestId(9), &session, &claude(), "fake-unmarked");
}

#[test]
fn replacing_a_live_session_closes_the_old_connection_silently() {
    let mut fake = Fake::with(a_and_b());
    let session = SessionId::new();
    fake.create_on(RequestId(1), &session, &backend("a"), "fake-a");
    // A `SessionClosed` or `RequestFailed` from the old connection would arrive first.
    fake.create_on(RequestId(2), &session, &backend("b"), "fake-b");
    fake.prompt(&session);
    let expected = whole_turn(&session);
    assert_eq!(fake.take(expected.len()), expected);

    let Fake {
        backend,
        mut events,
        waiter,
        ..
    } = fake;
    backend.shutdown();
    assert_eq!(
        wait_for(&waiter, &mut events, WAIT),
        None,
        "neither connection reports anything more"
    );
}

/// Shuts `fake` down and checks that nothing more was reported.
fn assert_silent_until_shutdown(fake: Fake, why: &str) {
    let Fake {
        backend,
        mut events,
        waiter,
        ..
    } = fake;
    backend.shutdown();
    assert_eq!(wait_for(&waiter, &mut events, WAIT), None, "{why}");
}

#[test]
fn closing_a_running_session_ends_it_silently() {
    let mut fake = Fake::start("slow");
    let session = fake.create();
    fake.prompt(&session);
    assert_eq!(
        fake.take(2),
        [
            update(&session, AgentUpdate::TurnStarted),
            update(&session, AgentUpdate::AgentText("working…".to_owned())),
        ]
    );

    fake.backend
        .close_session(session.clone())
        .expect("the close is queued");

    // Commands run in order, so the close is done once the next session is reported; a
    // cancelled turn end or a `SessionClosed` of the closed one would arrive before it.
    let next = fake.create();
    assert_eq!(
        fake.backend.cancel(session.clone()),
        Err(BackendError::UnknownSession(session))
    );
    fake.backend.cancel(next).expect("the other session lives");
    assert_silent_until_shutdown(fake, "the closed session reports nothing more");
}

#[test]
fn closing_a_session_still_being_opened_drops_its_report() {
    let mut fake = Fake::start("happy");
    let opening = SessionId::new();
    fake.backend
        .new_session(
            RequestId(1),
            opening.clone(),
            &claude(),
            &at(cwd()),
            SessionSetup::for_role(ToolRole::Plain),
        )
        .expect("the create is queued");

    fake.backend
        .close_session(opening.clone())
        .expect("a session being opened can be closed");
    fake.backend
        .close_session(opening.clone())
        .expect("closing it again is no error");

    // Its `SessionCreated` would arrive before the next session's.
    fake.create();
    assert_eq!(
        fake.backend.cancel(opening.clone()),
        Err(BackendError::UnknownSession(opening))
    );
    assert_silent_until_shutdown(fake, "the closed session reports nothing");
}

/// The children the fake agent's `orchestrates` script proposes.
fn proposed_children() -> OrchestratorTool {
    let child = |repository, prompt: &str, title: &str| ProposedChild {
        suggested: partitur_core::Suggested::default(),
        repository: RepositoryId::try_from(repository).expect("a valid repository id"),
        prompt: prompt.to_owned(),
        title: title.to_owned(),
        title_source: partitur_core::TitleSource::Given,
        base: None,
    };
    OrchestratorTool::ProposeChildren(vec![
        child("api", "Add the endpoint", "API endpoint"),
        child("web", "Add the page", "Web page"),
    ])
}

/// Runs a turn of the `orchestrates` script in `session`, checks that it starts and that its
/// tool call reaches the tool server's calls, answers it and checks that the agent streams
/// the answer back and ends the turn.
fn round_trip_a_tool_call(fake: &mut Fake, session: &SessionId) {
    fake.prompt(session);
    assert_eq!(fake.next(), update(session, AgentUpdate::TurnStarted));
    let call = fake.next_call();
    assert_eq!(call.session, *session);
    assert_eq!(call.tool, proposed_children().into());

    call.reply.send(Ok(PROPOSAL_RECORDED.into()));
    assert_eq!(
        fake.take(2),
        [
            update(
                session,
                AgentUpdate::AgentText(PROPOSAL_RECORDED.to_owned())
            ),
            update(session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
        ]
    );
}

#[test]
fn an_orchestrator_session_registers_the_tools_and_a_call_round_trips() {
    let mut fake = Fake::start("orchestrates");
    let session = fake.create_as(ToolRole::Orchestrator);
    round_trip_a_tool_call(&mut fake, &session);
}

/// Runs a turn of the `reports-tools` script in `session` and returns the tool server URL the
/// session was opened with and the `Authorization` header it was given for it, if any, both
/// as the agent's message is reported: with `<token>` where the session's token was. Before
/// that it checks that the tool server reports the agent's superpowers call, which it does
/// only with the right token, and that the server's answer is streamed back.
fn tools_of(fake: &mut Fake, session: &SessionId) -> (String, Option<String>) {
    fake.prompt(session);
    assert_eq!(fake.next(), update(session, AgentUpdate::TurnStarted));
    let [text, ended] = fake.take(2).try_into().expect("two events");
    assert_eq!(
        fake.reports.try_recv().expect("the call is reported"),
        BackendEvent::ToolReported {
            session: session.clone(),
            tool: ModuleEvent::from(SuperpowersV7Event::StartBrainstorming).into(),
        }
    );
    assert_eq!(
        ended,
        update(session, AgentUpdate::TurnEnded(StopReason::EndTurn))
    );
    let BackendEvent::Update {
        update: AgentUpdate::AgentText(text),
        ..
    } = text
    else {
        panic!("expected the agent's text, got {text:?}");
    };
    let [url, authorization, answer] = text
        .lines()
        .collect::<Vec<_>>()
        .try_into()
        .expect("the URL, the header and the answer, a line each");
    assert_eq!(answer, "recorded");
    let authorization = (authorization != "none").then(|| authorization.to_owned());
    (url.to_owned(), authorization)
}

/// Checks that the fake agent playing `reports-tools` under its default name, Claude Code's
/// adapter's, was given the tools of a session in `role` with the token in the header, and
/// that the session's URL ends with `suffix`.
fn assert_claude_is_given_the_header(role: ToolRole, suffix: &str) {
    let mut fake = Fake::start("reports-tools");
    let session = fake.create_as(role);

    let (url, authorization) = tools_of(&mut fake, &session);

    let endpoint = fake.endpoints.endpoint(&session, role);
    assert!(
        endpoint.url.ends_with(&format!("/{session}{suffix}")),
        "{endpoint:?}"
    );
    assert_eq!(url, endpoint.url);
    // The agent's message names the header it was given, and the token in it is taken out
    // before the message is reported: a transcript must not hold it.
    assert_eq!(authorization.as_deref(), Some("Bearer <token>"));
    assert_eq!(endpoint.redacted(&endpoint.bearer()), "Bearer <token>");
}

#[test]
fn an_agent_partitur_does_not_know_is_given_its_token_in_the_url() {
    let name = (AGENT_NAME_VAR.to_owned(), "Some Agent".to_owned());
    let mut fake = Fake::with(only_claude(fake_agent("reports-tools", vec![name])));
    let session = fake.create_as(ToolRole::Orchestrator);

    let (url, authorization) = tools_of(&mut fake, &session);

    let endpoint = fake.endpoints.endpoint(&session, ToolRole::Orchestrator);
    // The URL the agent names ends with its token, which is taken out before the message is
    // reported.
    assert_eq!(url, format!("{}/<token>", endpoint.url));
    assert_eq!(authorization, None);
}

#[test]
fn a_repository_session_registers_the_tools_too() {
    assert_claude_is_given_the_header(ToolRole::Plain, "");
}

#[test]
fn an_orchestrator_session_registers_the_orchestrator_url() {
    assert_claude_is_given_the_header(ToolRole::Orchestrator, "/orchestrator");
}

#[test]
fn a_child_session_registers_the_child_url() {
    assert_claude_is_given_the_header(ToolRole::Child, "/child");
}

#[test]
fn a_loaded_orchestrator_session_registers_the_tools_again() {
    let mut fake = Fake::start("orchestrates");
    let session = SessionId::new();
    fake.backend
        .load_session(
            RequestId(2),
            session.clone(),
            &claude(),
            &BackendSessionId::new("fake-1"),
            &at(cwd()),
            SessionSetup::for_role(ToolRole::Orchestrator),
        )
        .expect("the load is queued");
    assert_eq!(
        fake.next(),
        BackendEvent::SessionLoaded {
            request: RequestId(2),
            session: session.clone(),
            config: fake_config("sonnet", "high"),
        }
    );
    round_trip_a_tool_call(&mut fake, &session);
}

/// A fresh file for the fake agent to log the methods of its untyped requests to.
fn method_log() -> PathBuf {
    std::env::temp_dir().join(format!("partitur-fake-{}.log", SessionId::new()))
}

/// Starts a backend whose only adapter is the fake agent playing `script`, logging the methods
/// of its untyped requests to `log`.
fn logging(script: &str, log: &Path) -> Fake {
    let env = vec![(LOG_VAR.to_owned(), log.display().to_string())];
    Fake::with(only_claude(fake_agent(script, env)))
}

/// The methods the fake agent logged to `log`, oldest first; none when it logged nothing.
fn methods(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// The Jira issue widget the `widgets` scripts serve.
fn jira_widget() -> Widget {
    Widget {
        server: "atlassian".to_owned(),
        uri: "ui://jira/issue".to_owned(),
        html: "<p>issue</p>".to_owned(),
        meta: "{}".to_owned(),
    }
}

/// The announcement of the widget tool call `id`, with its widget in `widget`.
fn widget_call(session: &SessionId, id: &str, widget: WidgetSlot) -> BackendEvent {
    update(
        session,
        AgentUpdate::ToolCall {
            id: ToolCallId::new(id),
            title: "getJiraIssue".to_owned(),
            kind: ToolKind::Other,
            status: ToolStatus::Pending,
            content: Vec::new(),
            locations: Vec::new(),
            raw_input: Some(r#"{"issueKey":"PROJ-1"}"#.to_owned()),
            call_result: None,
            widget: Some(widget),
        },
    )
}

/// The change of the tool call `id` to `widget`, and nothing else.
fn widget_change(session: &SessionId, id: &str, widget: WidgetSlot) -> BackendEvent {
    update(
        session,
        AgentUpdate::ToolCallUpdate {
            id: ToolCallId::new(id),
            title: None,
            kind: None,
            status: None,
            content: None,
            raw_output: None,
            raw_input: None,
            call_result: None,
            widget: Some(widget),
        },
    )
}

/// Checks that `event` completes the widget tool call `id` with its text and its MCP result.
fn assert_widget_result(event: &BackendEvent, session: &SessionId, id: &str) {
    let BackendEvent::Update {
        session: s,
        update:
            AgentUpdate::ToolCallUpdate {
                id: call,
                title: None,
                kind: None,
                status: Some(ToolStatus::Completed),
                content: Some(content),
                raw_output: None,
                raw_input: None,
                call_result: Some(result),
                widget: None,
            },
    } = event
    else {
        panic!("expected the completion of {id}, got {event:?}");
    };
    assert_eq!((s, call.as_str()), (session, id));
    assert_eq!(
        *content,
        [ToolContent::Text("PROJ-1: Fix the login".to_owned())]
    );
    let result: serde_json::Value = serde_json::from_str(result).expect("the result is JSON");
    assert_eq!(
        result,
        serde_json::json!({
            "content": [{"type": "text", "text": "PROJ-1: Fix the login"}],
            "structuredContent": {"key": "PROJ-1", "summary": "Fix the login"},
            "isError": false,
        })
    );
}

/// The widget being read from the `atlassian` server.
fn loading() -> WidgetSlot {
    WidgetSlot::Loading {
        server: "atlassian".to_owned(),
        uri: "ui://jira/issue".to_owned(),
    }
}

#[test]
fn widget_tool_call_reports_loading_then_ready() {
    let log = method_log();
    let mut fake = logging("widgets", &log);
    let session = fake.create();
    fake.prompt(&session);
    assert_eq!(fake.next(), update(&session, AgentUpdate::TurnStarted));
    assert_eq!(fake.next(), widget_call(&session, "w1", loading()));
    assert_widget_result(&fake.next(), &session, "w1");
    // The read is answered after the agent's turn, which never waits for it.
    assert_eq!(
        fake.take(2),
        [
            update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
            widget_change(&session, "w1", WidgetSlot::Ready(jira_widget())),
        ]
    );
    assert_eq!(
        methods(&log),
        ["_partitur/widget_tools", "_partitur/read_widget"]
    );
}

#[test]
fn second_call_uses_cached_widget() {
    let log = method_log();
    let mut fake = logging("widgets", &log);
    let session = fake.create();
    fake.prompt(&session);
    assert_eq!(fake.take(5).len(), 5);
    fake.prompt(&session);
    assert_eq!(fake.next(), update(&session, AgentUpdate::TurnStarted));
    let ready = WidgetSlot::Ready(jira_widget());
    assert_eq!(fake.next(), widget_call(&session, "w2", ready));
    assert_widget_result(&fake.next(), &session, "w2");
    assert_eq!(
        fake.next(),
        update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn))
    );
    assert_eq!(
        methods(&log),
        ["_partitur/widget_tools", "_partitur/read_widget"]
    );
}

#[test]
fn read_failure_reports_failed() {
    let mut fake = Fake::start("widgets-failing");
    let session = fake.create();
    fake.prompt(&session);
    assert_eq!(fake.next(), update(&session, AgentUpdate::TurnStarted));
    assert_eq!(fake.next(), widget_call(&session, "w1", loading()));
    assert_widget_result(&fake.next(), &session, "w1");
    assert_eq!(
        fake.next(),
        update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn))
    );
    let failed = fake.next();
    let BackendEvent::Update {
        update:
            AgentUpdate::ToolCallUpdate {
                id,
                widget: Some(WidgetSlot::Failed { server, uri, error }),
                ..
            },
        ..
    } = &failed
    else {
        panic!("expected the failed widget, got {failed:?}");
    };
    assert_eq!(
        (id.as_str(), server.as_str(), uri.as_str()),
        ("w1", "atlassian", "ui://jira/issue")
    );
    assert!(error.contains("Server not found: atlassian"), "{error}");
}

#[test]
fn no_capability_sends_no_widget_requests() {
    let log = method_log();
    let mut fake = logging("happy", &log);
    let session = fake.create();
    fake.prompt(&session);
    let expected = whole_turn(&session);
    assert_eq!(fake.take(expected.len()), expected);
    assert_eq!(methods(&log), Vec::<String>::new());
}

/// The announcement of the call `id` of `mcp__other__lookup`, a tool without a widget.
fn unknown_call(session: &SessionId, id: &str) -> BackendEvent {
    update(
        session,
        AgentUpdate::ToolCall {
            id: ToolCallId::new(id),
            title: "lookup".to_owned(),
            kind: ToolKind::Other,
            status: ToolStatus::Pending,
            content: Vec::new(),
            locations: Vec::new(),
            raw_input: None,
            call_result: None,
            widget: None,
        },
    )
}

#[test]
fn late_widget_tool_is_found_on_refresh() {
    let log = method_log();
    let mut fake = logging("widgets-late", &log);
    let session = fake.create();
    fake.prompt(&session);
    assert_eq!(fake.next(), update(&session, AgentUpdate::TurnStarted));
    // The list at the session's start named no tool, so the call carries no widget yet.
    let BackendEvent::Update {
        update: AgentUpdate::ToolCall { id, widget, .. },
        ..
    } = fake.next()
    else {
        panic!("expected the widget tool call");
    };
    assert_eq!((id.as_str(), widget), ("w1", None));
    assert_widget_result(&fake.next(), &session, "w1");
    // The other unknown tool waits for the same list instead of asking for one of its own.
    assert_eq!(fake.next(), unknown_call(&session, "u1"));
    assert_eq!(
        fake.take(3),
        [
            update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
            widget_change(&session, "w1", loading()),
            widget_change(&session, "w1", WidgetSlot::Ready(jira_widget())),
        ]
    );

    // The tool still unknown after the list asks for no other.
    fake.prompt(&session);
    assert_eq!(fake.next(), update(&session, AgentUpdate::TurnStarted));
    let ready = WidgetSlot::Ready(jira_widget());
    assert_eq!(fake.next(), widget_call(&session, "w2", ready));
    assert_widget_result(&fake.next(), &session, "w2");
    assert_eq!(
        fake.take(2),
        [
            unknown_call(&session, "u2"),
            update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
        ]
    );
    // The agent answers in order: once this change is answered, it took in every request sent
    // before it.
    fake.backend
        .set_config(
            session.clone(),
            &ConfigId::new("model"),
            &ConfigValueId::new("opus"),
        )
        .expect("the change is queued");
    assert_eq!(
        fake.next(),
        update(
            &session,
            AgentUpdate::ConfigOptions(fake_config("opus", "high"))
        )
    );
    assert_eq!(
        methods(&log),
        [
            "_partitur/widget_tools",
            "_partitur/widget_tools",
            "_partitur/read_widget"
        ]
    );
}

#[test]
fn a_server_status_notice_lists_the_widget_tools_again() {
    let log = method_log();
    let mut fake = logging("widgets-later", &log);
    let session = fake.create();
    fake.prompt(&session);
    assert_eq!(
        fake.take(3),
        [
            update(&session, AgentUpdate::TurnStarted),
            update(
                &session,
                AgentUpdate::Notice("MCP server atlassian connected".to_owned())
            ),
            update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
        ]
    );
    fake.prompt(&session);
    assert_eq!(fake.next(), update(&session, AgentUpdate::TurnStarted));
    assert_eq!(fake.next(), widget_call(&session, "w1", loading()));
    assert_widget_result(&fake.next(), &session, "w1");
    assert_eq!(
        fake.take(2),
        [
            update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
            widget_change(&session, "w1", WidgetSlot::Ready(jira_widget())),
        ]
    );
    assert_eq!(
        methods(&log),
        [
            "_partitur/widget_tools",
            "_partitur/widget_tools",
            "_partitur/read_widget"
        ]
    );
}

/// The fake ACP v1 agent playing `script`, with `args` after it.
fn fake_copilot(script: &str, args: Vec<String>) -> AcpConfig {
    AcpConfig {
        command: PathBuf::from(env!("CARGO_BIN_EXE_fake-copilot")),
        args: std::iter::once(script.to_owned()).chain(args).collect(),
        env: Vec::new(),
        thinking_display: ThinkingDisplay::Summarized,
        instructions_dir: None,
        agent: None,
    }
}

/// Starts a backend whose only adapter, [`claude`], is the fake v1 agent playing `script`.
fn copilot(script: &str) -> Fake {
    Fake::with(only_claude(fake_copilot(script, vec![])))
}

/// Copilot's asking mode, which Partitur switches its sessions to.
const AGENT_MODE: &str = "https://agentclientprotocol.com/protocol/session-modes#agent";

/// The current value of the option `id` in `config`, if it has one.
fn current<'a>(config: &'a [ConfigOption], id: &str) -> Option<&'a str> {
    config
        .iter()
        .find(|option| option.id.as_str() == id)
        .map(|option| option.current.as_str())
}

/// The ids of `config`'s options, in order.
fn config_ids(config: &[ConfigOption]) -> Vec<&str> {
    config.iter().map(|option| option.id.as_str()).collect()
}

/// Creates a session on the fake v1 agent, checks that it was reported as `cp-1`, and returns
/// it with the config it was reported with.
fn create_on_copilot(fake: &mut Fake) -> (SessionId, Vec<ConfigOption>) {
    create_on_copilot_as(fake, ToolRole::Plain)
}

/// Creates a session in `role` on the fake v1 agent, as [`create_on_copilot`] does.
fn create_on_copilot_as(fake: &mut Fake, role: ToolRole) -> (SessionId, Vec<ConfigOption>) {
    let session = SessionId::new();
    fake.backend
        .new_session(
            RequestId(1),
            session.clone(),
            &claude(),
            &at(cwd()),
            SessionSetup::for_role(role),
        )
        .expect("the create is queued");
    let BackendEvent::SessionCreated {
        request,
        session: created,
        backend_session,
        config,
    } = fake.next()
    else {
        panic!("the session was not created");
    };
    assert_eq!(
        (request, created, backend_session),
        (RequestId(1), session.clone(), BackendSessionId::new("cp-1"))
    );
    (session, config)
}

/// The fake v1 agent's tool call `t1`, pending.
fn v1_call(session: &SessionId) -> BackendEvent {
    update(
        session,
        AgentUpdate::ToolCall {
            id: ToolCallId::new("t1"),
            title: "Read README.md".to_owned(),
            kind: ToolKind::Read,
            status: ToolStatus::Pending,
            content: Vec::new(),
            locations: Vec::new(),
            raw_input: None,
            call_result: None,
            widget: None,
        },
    )
}

/// The fake v1 agent's change ending the tool call `t1` with `status` and `output`.
fn v1_call_ended(session: &SessionId, status: ToolStatus, output: &str) -> BackendEvent {
    update(
        session,
        AgentUpdate::ToolCallUpdate {
            id: ToolCallId::new("t1"),
            title: None,
            kind: None,
            status: Some(status),
            content: Some(vec![ToolContent::Text(output.to_owned())]),
            raw_output: None,
            raw_input: None,
            call_result: None,
            widget: None,
        },
    )
}

/// The events of one whole turn of the fake v1 agent's `happy` script.
fn v1_turn(session: &SessionId) -> Vec<BackendEvent> {
    vec![
        update(session, AgentUpdate::TurnStarted),
        update(session, AgentUpdate::AgentText("Hello ".to_owned())),
        update(session, AgentUpdate::AgentText("world".to_owned())),
        v1_call(session),
        v1_call_ended(session, ToolStatus::Completed, "ok"),
        update(session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
    ]
}

#[test]
fn a_v1_agent_opens_a_session() {
    let mut fake = copilot("happy");
    let (session, config) = create_on_copilot(&mut fake);
    assert_eq!(config_ids(&config), ["mode", "allow_all", "model"]);
    assert_eq!(fake.backend.cancel(session), Ok(()), "the session is live");
}

#[test]
fn a_v1_session_is_switched_to_asking() {
    let mut fake = copilot("happy");
    // The fake opens its sessions in `#autopilot` with `allow_all` on and accepts only the
    // asking values, so any other switch would fail the create.
    let (session, config) = create_on_copilot(&mut fake);
    assert_eq!(current(&config, "mode"), Some(AGENT_MODE));
    assert_eq!(current(&config, "allow_all"), Some("off"));
    assert_eq!(current(&config, "model"), Some("gpt-5"));
    // No notice follows: the agent asks before acting.
    assert_nothing_more(&mut fake, &session);
}

#[test]
fn a_v1_session_without_asking_settings_is_reported_with_the_notice() {
    let mut fake = copilot("modeless");
    let session = SessionId::new();
    fake.backend
        .new_session(
            RequestId(1),
            session.clone(),
            &claude(),
            &at(cwd()),
            SessionSetup::for_role(ToolRole::Plain),
        )
        .expect("the create is queued");
    let created = fake.next();
    assert!(
        matches!(
            &created,
            BackendEvent::SessionCreated { session: s, config, .. }
                if *s == session && config_ids(config) == ["model"]
        ),
        "unexpected event: {created:?}"
    );
    assert_eq!(
        fake.next(),
        update(
            &session,
            AgentUpdate::Notice(
                "this agent offers no default (ask) mode; permissions follow the agent's own \
                 policy"
                    .to_owned()
            )
        )
    );
}

#[test]
fn a_v1_agent_runs_in_the_process_its_v2_initialize_started() {
    let log = method_log();
    let mut config = fake_copilot("happy", vec![]);
    config.env = vec![(LOG_VAR.to_owned(), log.display().to_string())];
    let mut fake = Fake::with(only_claude(config));
    let (session, _) = create_on_copilot(&mut fake);
    fake.prompt(&session);
    let expected = v1_turn(&session);
    assert_eq!(fake.take(expected.len()), expected);
    // A second process would have been initialized again, by the v1 client.
    assert_eq!(
        methods(&log),
        [
            "initialize",
            "session/new",
            "session/set_config_option",
            "session/set_config_option",
            "session/prompt"
        ]
    );
    let _ = std::fs::remove_file(log);
}

/// The argument that starts Copilot without its editing and shell tools.
const EXCLUDED_FOR_ORCHESTRATOR: &str = "--excluded-tools=edit,create,apply_patch,bash,powershell";

#[test]
fn a_copilot_orchestrator_restarts_without_editing_tools() {
    let log = method_log();
    let mut fake = logging_copilot("records-args", &log);
    let (session, _) = create_on_copilot_as(&mut fake, ToolRole::Orchestrator);
    // The first process is only initialized; the session is opened on the second, which
    // holds no editing or shell tool.
    assert_eq!(
        methods(&log),
        [
            "records-args",
            "initialize",
            "records-args",
            EXCLUDED_FOR_ORCHESTRATOR,
            "initialize",
            "session/new",
            "session/set_config_option",
            "session/set_config_option",
        ]
    );
    // The discarded process reported nothing: the next event is the session's turn.
    fake.prompt(&session);
    let expected = v1_turn(&session);
    assert_eq!(fake.take(expected.len()), expected);
    assert_nothing_more(&mut fake, &session);
    let _ = std::fs::remove_file(log);
}

#[test]
fn a_backend_known_to_run_copilot_starts_its_orchestrator_once_without_editing_tools() {
    let log = method_log();
    let mut config = fake_copilot("records-args", Vec::new());
    config.env = vec![(LOG_VAR.to_owned(), log.display().to_string())];
    config.agent = Some(partitur_backend_acp::AgentKind::Copilot);
    let mut fake = Fake::with(only_claude(config));
    create_on_copilot_as(&mut fake, ToolRole::Orchestrator);
    // No process is started only to be discarded: the first one holds no editing tool.
    assert_eq!(
        methods(&log),
        [
            "records-args",
            EXCLUDED_FOR_ORCHESTRATOR,
            "initialize",
            "session/new",
            "session/set_config_option",
            "session/set_config_option",
        ]
    );
    let _ = std::fs::remove_file(log);
}

#[test]
fn a_copilot_orchestrators_configured_exclusion_gets_the_editing_tools() {
    let log = method_log();
    let mut config = fake_copilot(
        "records-args",
        vec!["--excluded-tools=web_fetch,bash".into()],
    );
    config.env = vec![(LOG_VAR.to_owned(), log.display().to_string())];
    let mut fake = Fake::with(only_claude(config));
    create_on_copilot_as(&mut fake, ToolRole::Orchestrator);
    // One list, holding the configured tools and the missing ones, and one restart only.
    assert_eq!(
        methods(&log),
        [
            "records-args",
            "--excluded-tools=web_fetch,bash",
            "initialize",
            "records-args",
            "--excluded-tools=web_fetch,bash,edit,create,apply_patch,powershell",
            "initialize",
            "session/new",
            "session/set_config_option",
            "session/set_config_option",
        ]
    );
    let _ = std::fs::remove_file(log);
}

#[test]
fn a_copilot_child_starts_once() {
    let log = method_log();
    let mut fake = logging_copilot("records-args", &log);
    create_on_copilot_as(&mut fake, ToolRole::Child);
    assert_eq!(
        methods(&log),
        [
            "records-args",
            "initialize",
            "session/new",
            "session/set_config_option",
            "session/set_config_option",
        ]
    );
    let _ = std::fs::remove_file(log);
}

#[test]
fn a_v1_turn_streams_and_ends_on_the_response() {
    let mut fake = copilot("happy");
    let (session, _) = create_on_copilot(&mut fake);
    fake.prompt(&session);
    let expected = v1_turn(&session);
    assert_eq!(fake.take(expected.len()), expected);
    // The next event answers a later command: the turn ended exactly once.
    fake.backend
        .set_config(
            session.clone(),
            &ConfigId::new("model"),
            &ConfigValueId::new("gpt-5"),
        )
        .expect("the change is queued");
    let next = fake.next();
    assert!(
        matches!(
            &next,
            BackendEvent::Update {
                update: AgentUpdate::ConfigOptions(_),
                ..
            }
        ),
        "unexpected event: {next:?}"
    );
}

#[test]
fn a_v1_load_replays_into_a_closed_gate() {
    let mut fake = copilot("happy");
    let session = SessionId::new();
    fake.backend
        .load_session(
            RequestId(2),
            session.clone(),
            &claude(),
            &BackendSessionId::new("cp-1"),
            &at(cwd()),
            SessionSetup::for_role(ToolRole::Plain),
        )
        .expect("the load is queued");
    let loaded = fake.next();
    assert!(
        matches!(
            &loaded,
            BackendEvent::SessionLoaded { request: RequestId(2), session: s, config }
                if *s == session
                    && config_ids(config) == ["mode", "allow_all", "model"]
                    && current(config, "mode") == Some(AGENT_MODE)
                    && current(config, "allow_all") == Some("off")
        ),
        "unexpected event: {loaded:?}"
    );
    // The replayed `earlier` and `earlier reply` would arrive first if they were forwarded.
    fake.prompt(&session);
    let expected = v1_turn(&session);
    assert_eq!(fake.take(expected.len()), expected);
}

#[test]
fn a_failing_v1_load_reports_request_failed() {
    let mut fake = copilot("load-fails");
    let session = SessionId::new();
    fake.backend
        .load_session(
            RequestId(3),
            session.clone(),
            &claude(),
            &BackendSessionId::new("gone"),
            &at(cwd()),
            SessionSetup::for_role(ToolRole::Plain),
        )
        .expect("the load is queued");
    let event = fake.next();
    assert!(
        matches!(
            &event,
            BackendEvent::RequestFailed {
                request: RequestId(3),
                session: s,
                error: SessionFailure::RequestFailed(error),
            } if *s == session && error.contains("no session gone")
        ),
        "unexpected event: {event:?}"
    );
}

#[test]
fn a_refused_v1_prompt_fails_the_turn() {
    let mut fake = copilot("prompt-fails");
    let (session, _) = create_on_copilot(&mut fake);
    for _ in 0..2 {
        fake.prompt(&session);
        assert_eq!(fake.next(), update(&session, AgentUpdate::TurnStarted));
        let failed = fake.next();
        assert!(
            matches!(
                &failed,
                BackendEvent::Update { session: s, update: AgentUpdate::Failed(error) }
                    if *s == session && error.contains("Authentication required")
            ),
            "unexpected event: {failed:?}"
        );
    }
}

/// Runs a turn of the fake v1 agent's `asks` script, answers its permission request with
/// `answer` and checks that the tool call ends with `status` and `output`.
fn answer_v1_permission(answer: Option<&str>, status: ToolStatus, output: &str) {
    let mut fake = copilot("asks");
    let (session, _) = create_on_copilot(&mut fake);
    fake.prompt(&session);
    let asked = update(
        &session,
        AgentUpdate::PermissionRequested {
            id: PermissionId(0),
            tool_call_id: ToolCallId::new("t1"),
            title: "Read README.md".to_owned(),
            kind: ToolKind::Read,
            options: vec![
                PermissionOption {
                    id: PermissionOptionId::new("allow_once"),
                    name: "Allow".to_owned(),
                    kind: PermissionKind::AllowOnce,
                },
                PermissionOption {
                    id: PermissionOptionId::new("reject_once"),
                    name: "Reject".to_owned(),
                    kind: PermissionKind::RejectOnce,
                },
            ],
            name: None,
            locations: Vec::new(),
            partitur_tool: false,
            command: None,
        },
    );
    let expected = vec![
        update(&session, AgentUpdate::TurnStarted),
        v1_call(&session),
        asked,
    ];
    assert_eq!(fake.take(expected.len()), expected);
    fake.backend
        .respond_permission(
            session.clone(),
            PermissionId(0),
            answer.map(PermissionOptionId::new).into(),
        )
        .expect("the answer is queued");
    assert_eq!(
        fake.take(2),
        [
            v1_call_ended(&session, status, output),
            update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
        ]
    );
}

#[test]
fn a_v1_permission_request_is_asked_and_the_answer_reaches_the_agent() {
    answer_v1_permission(Some("allow_once"), ToolStatus::Completed, "ok");
}

#[test]
fn a_rejected_v1_permission_fails_the_tool_call() {
    answer_v1_permission(Some("reject_once"), ToolStatus::Failed, "reject_once");
}

#[test]
fn a_cancelled_v1_permission_reaches_the_agent_as_cancelled() {
    answer_v1_permission(None, ToolStatus::Failed, "cancelled");
}

#[test]
fn a_v1_config_change_reports_the_new_options_or_the_refusal() {
    let mut fake = copilot("happy");
    let (session, _) = create_on_copilot(&mut fake);
    let set = |fake: &Fake, option: &str, value: &str| {
        fake.backend
            .set_config(
                session.clone(),
                &ConfigId::new(option),
                &ConfigValueId::new(value),
            )
            .expect("the change is queued");
    };
    set(&fake, "model", "claude-sonnet-4.5");
    let changed = fake.next();
    assert!(
        matches!(
            &changed,
            BackendEvent::Update { session: s, update: AgentUpdate::ConfigOptions(config) }
                if *s == session
                    && config.iter().any(|option| option.id.as_str() == "model"
                        && option.current.as_str() == "claude-sonnet-4.5")
        ),
        "unexpected event: {changed:?}"
    );
    // The fake accepts only the asking values of `mode` and `allow_all`.
    let autopilot = "https://agentclientprotocol.com/protocol/session-modes#autopilot";
    for (refused_option, refused_value) in
        [("model", "haiku"), ("mode", autopilot), ("allow_all", "on")]
    {
        set(&fake, refused_option, refused_value);
        let refused = fake.next();
        assert!(
            matches!(
                &refused,
                BackendEvent::Update {
                    session: s,
                    update: AgentUpdate::ConfigRejected { option, value, error },
                } if *s == session
                    && option.as_str() == refused_option
                    && value.as_str() == refused_value
                    && error.contains("refusing")
            ),
            "unexpected event: {refused:?}"
        );
    }
}

/// Checks that the next event of `fake` answers a config change asked for now: nothing else
/// was still on its way, so a turn ended exactly once.
fn assert_nothing_more(fake: &mut Fake, session: &SessionId) {
    fake.backend
        .set_config(
            session.clone(),
            &ConfigId::new("model"),
            &ConfigValueId::new("gpt-5"),
        )
        .expect("the change is queued");
    let next = fake.next();
    assert!(
        matches!(
            &next,
            BackendEvent::Update {
                update: AgentUpdate::ConfigOptions(_),
                ..
            }
        ),
        "unexpected event: {next:?}"
    );
}

/// The events of a turn of the fake v1 agent that reports Copilot's session events: the
/// `assistant.idle` ends the turn and opens one item of background work, which the
/// `session.idle` ends.
fn copilot_turn(session: &SessionId) -> Vec<BackendEvent> {
    vec![
        update(session, AgentUpdate::TurnStarted),
        update(session, AgentUpdate::AgentText("done".to_owned())),
        update(session, AgentUpdate::RunningBackground(1)),
        update(session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
        update(session, AgentUpdate::RunningBackground(0)),
    ]
}

#[test]
fn copilot_events_end_the_turn() {
    // `background` sends the `session.idle`, and so the prompt's answer, 300 ms after the
    // `assistant.idle`: the turn ends before the answer arrives.
    for script in ["events", "background"] {
        let mut fake = copilot(script);
        let (session, _) = create_on_copilot(&mut fake);
        let prompted = Instant::now();
        fake.prompt(&session);
        let mut expected = copilot_turn(&session);
        let work_ended = expected.pop().expect("the background work ends");
        assert_eq!(fake.take(expected.len()), expected, "{script}");
        assert_eq!(fake.next(), work_ended, "{script}");
        if script == "background" {
            assert!(
                prompted.elapsed() >= Duration::from_millis(300),
                "the background work ended before it ran its 300 ms"
            );
        }
        assert_nothing_more(&mut fake, &session);
    }
}

#[test]
fn subagent_updates_are_dropped() {
    let log = method_log();
    let mut config = fake_copilot("subagent", vec![]);
    config.env = vec![(LOG_VAR.to_owned(), log.display().to_string())];
    let mut fake = Fake::with(only_claude(config));
    let (session, _) = create_on_copilot(&mut fake);
    fake.prompt(&session);
    // The subagent's text and its `assistant.idle`, both sent before `done`, would show up
    // before it.
    let expected = copilot_turn(&session);
    assert_eq!(fake.take(expected.len()), expected);
    assert_nothing_more(&mut fake, &session);
    assert!(
        methods(&log).contains(&"sent the subagent's updates".to_owned()),
        "the subagent's updates were sent"
    );
    let _ = std::fs::remove_file(log);
}

#[test]
fn a_subagents_permission_request_keeps_its_calls_kind_and_title() {
    // An orchestrator's edit requests are denied by the kind they report, so a subagent's
    // request, which names only its call, must take the kind from that call.
    let mut fake = copilot("subagent-asks");
    let (session, _) = create_on_copilot_as(&mut fake, ToolRole::Orchestrator);
    fake.prompt(&session);
    let asked = update(
        &session,
        AgentUpdate::PermissionRequested {
            id: PermissionId(0),
            tool_call_id: ToolCallId::new("s1"),
            title: "Edit src/lib.rs".to_owned(),
            kind: ToolKind::Edit,
            options: vec![
                PermissionOption {
                    id: PermissionOptionId::new("allow_once"),
                    name: "Allow".to_owned(),
                    kind: PermissionKind::AllowOnce,
                },
                PermissionOption {
                    id: PermissionOptionId::new("reject_once"),
                    name: "Reject".to_owned(),
                    kind: PermissionKind::RejectOnce,
                },
            ],
            name: None,
            locations: Vec::new(),
            partitur_tool: false,
            command: None,
        },
    );
    // The subagent's call itself is not shown.
    let expected = vec![update(&session, AgentUpdate::TurnStarted), asked];
    assert_eq!(fake.take(expected.len()), expected);
    fake.backend
        .respond_permission(
            session.clone(),
            PermissionId(0),
            PermissionAnswer::Chosen(PermissionOptionId::new("reject_once")),
        )
        .expect("the answer is queued");
    assert_eq!(
        fake.take(1),
        [update(
            &session,
            AgentUpdate::TurnEnded(StopReason::EndTurn)
        )]
    );
    assert_nothing_more(&mut fake, &session);
}

#[test]
fn an_allowed_subagent_permission_ends_the_turn() {
    // The subagent's call is allowed once; the turn still ends, with nothing more shown.
    let mut fake = copilot("subagent-asks");
    let (session, _) = create_on_copilot_as(&mut fake, ToolRole::Orchestrator);
    fake.prompt(&session);
    let asked = update(
        &session,
        AgentUpdate::PermissionRequested {
            id: PermissionId(0),
            tool_call_id: ToolCallId::new("s1"),
            title: "Edit src/lib.rs".to_owned(),
            kind: ToolKind::Edit,
            options: vec![
                PermissionOption {
                    id: PermissionOptionId::new("allow_once"),
                    name: "Allow".to_owned(),
                    kind: PermissionKind::AllowOnce,
                },
                PermissionOption {
                    id: PermissionOptionId::new("reject_once"),
                    name: "Reject".to_owned(),
                    kind: PermissionKind::RejectOnce,
                },
            ],
            name: None,
            locations: Vec::new(),
            partitur_tool: false,
            command: None,
        },
    );
    // The subagent's call itself is not shown.
    let expected = vec![update(&session, AgentUpdate::TurnStarted), asked];
    assert_eq!(fake.take(expected.len()), expected);
    fake.backend
        .respond_permission(
            session.clone(),
            PermissionId(0),
            PermissionAnswer::Chosen(PermissionOptionId::new("allow_once")),
        )
        .expect("the answer is queued");
    assert_eq!(
        fake.take(1),
        [update(
            &session,
            AgentUpdate::TurnEnded(StopReason::EndTurn)
        )]
    );
    assert_nothing_more(&mut fake, &session);
}

#[test]
fn a_cancelled_v1_turn_ends_on_the_response() {
    let mut fake = copilot("slow");
    let (session, _) = create_on_copilot(&mut fake);
    fake.prompt(&session);
    assert_eq!(
        fake.take(2),
        [
            update(&session, AgentUpdate::TurnStarted),
            update(&session, AgentUpdate::AgentText("working…".to_owned())),
        ]
    );
    let started = Instant::now();
    fake.backend
        .cancel(session.clone())
        .expect("the cancel is queued");
    assert_eq!(
        fake.next_within(SLOW_WAIT),
        update(&session, AgentUpdate::TurnEnded(StopReason::Cancelled))
    );
    assert!(
        started.elapsed() < WAIT,
        "the turn ended on the cancel, not on its own"
    );
}

#[test]
fn a_prompt_during_an_open_prompt_waits() {
    let mut fake = copilot("interrupts");
    let (session, _) = create_on_copilot(&mut fake);
    // Sent at once, the second prompt would cancel the first, which would then stream
    // `Info: Operation cancelled by user` and end cancelled.
    fake.prompt(&session);
    fake.prompt(&session);
    let expected = [copilot_turn(&session), copilot_turn(&session)].concat();
    assert_eq!(fake.take(expected.len()), expected);
    assert_nothing_more(&mut fake, &session);
}

#[test]
#[allow(
    clippy::indexing_slicing,
    reason = "indexing a JSON value never panics"
)]
fn the_interrupts_fake_cancels_an_unanswered_prompt_on_a_second_one() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};

    // Partitur never sends a second prompt early, so the fake's Copilot-like interruption is
    // driven over the wire directly.
    let mut agent = Command::new(env!("CARGO_BIN_EXE_fake-copilot"))
        .arg("interrupts")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("the fake starts");
    let mut stdin = agent.stdin.take().expect("its stdin");
    let mut lines = BufReader::new(agent.stdout.take().expect("its stdout")).lines();
    let mut send = move |id: u64, method: &str, params: serde_json::Value| {
        let request =
            serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(stdin, "{request}").expect("the request is written");
    };
    // The messages up to the answer to `id`, that answer last.
    let mut until_answer = |id: u64| {
        let mut messages = Vec::new();
        for line in lines.by_ref() {
            let message: serde_json::Value =
                serde_json::from_str(&line.expect("a line")).expect("a message");
            let answer = message["id"] == id;
            messages.push(message);
            if answer {
                return messages;
            }
        }
        panic!("the fake exited before answering {id}");
    };
    send(1, "initialize", serde_json::json!({"protocolVersion": 1}));
    until_answer(1);
    send(
        2,
        "session/new",
        serde_json::json!({"cwd": "/", "mcpServers": []}),
    );
    until_answer(2);
    let prompt = |text: &str| {
        let block = serde_json::json!({"type": "text", "text": text});
        serde_json::json!({"sessionId": "cp-1", "prompt": [block]})
    };
    send(3, "session/prompt", prompt("a"));
    send(4, "session/prompt", prompt("b"));
    let first = until_answer(3);
    let answer = first.last().expect("the answer");
    assert_eq!(answer["result"]["stopReason"], "cancelled");
    let interrupted = first.iter().any(|message| {
        message["params"]["update"]["content"]["text"] == "Info: Operation cancelled by user"
    });
    assert!(interrupted, "the first turn streamed its interruption");
    let second = until_answer(4);
    let answer = second.last().expect("the answer");
    assert_eq!(answer["result"]["stopReason"], "end_turn");
    drop(send); // closes stdin, so the fake exits
    agent.wait().expect("the fake exits");
}

/// Starts a backend whose only adapter is the fake v1 agent playing `script`, logging the
/// methods of the requests it receives to `log`.
fn logging_copilot(script: &str, log: &Path) -> Fake {
    let mut config = fake_copilot(script, vec![]);
    config.env = vec![(LOG_VAR.to_owned(), log.display().to_string())];
    Fake::with(only_claude(config))
}

/// How many prompts the fake agent logged to `log`.
fn prompts(log: &Path) -> usize {
    methods(log)
        .iter()
        .filter(|method| *method == "session/prompt")
        .count()
}

#[test]
fn cancel_drops_held_prompts() {
    let log = method_log();
    let mut fake = logging_copilot("slow", &log);
    let (session, _) = create_on_copilot(&mut fake);
    fake.prompt(&session);
    fake.prompt(&session);
    fake.backend
        .cancel(session.clone())
        .expect("the cancel is queued");
    // The held prompt's turn is the one the agent's work ends: one end, cancelled.
    assert_eq!(
        fake.take(3),
        [
            update(&session, AgentUpdate::TurnStarted),
            update(&session, AgentUpdate::AgentText("working…".to_owned())),
            update(&session, AgentUpdate::TurnEnded(StopReason::Cancelled)),
        ]
    );
    // `assert_nothing_more`'s config change is a barrier: it reaches the agent after anything
    // sent before it, so a held prompt sent after all would be in the log once it is answered.
    assert_nothing_more(&mut fake, &session);
    assert_eq!(prompts(&log), 1, "the held prompt never reached the agent");
    let _ = std::fs::remove_file(log);
}

#[test]
fn a_prompt_held_behind_background_work_is_ended_by_cancel() {
    let log = method_log();
    let mut fake = logging_copilot("lingers", &log);
    let (session, _) = create_on_copilot(&mut fake);
    fake.prompt(&session);
    let mut expected = copilot_turn(&session);
    let work_ended = expected.pop().expect("the background work ends");
    assert_eq!(fake.take(expected.len()), expected);
    // The first prompt is answered only once the background work ends, which `lingers` keeps
    // running until the cancel: the second waits for it, and the cancel ends the turn the core
    // opened for it.
    fake.prompt(&session);
    fake.backend
        .cancel(session.clone())
        .expect("the cancel is queued");
    assert_eq!(
        fake.take(2),
        [
            update(&session, AgentUpdate::TurnEnded(StopReason::Cancelled)),
            work_ended,
        ]
    );
    assert_nothing_more(&mut fake, &session);
    assert_eq!(prompts(&log), 1, "the held prompt never reached the agent");
    let _ = std::fs::remove_file(log);
}

/// Starts a turn of the fake v1 agent's `orchestrates` script in a new orchestrator session
/// and checks that it reports the call of Partitur's `propose_children` and asks permission
/// for it, flagged as Partitur's own tool by the name its title gives.
fn orchestrate_on_copilot(fake: &mut Fake) -> SessionId {
    let (session, _) = create_on_copilot_as(fake, ToolRole::Orchestrator);
    fake.prompt(&session);
    let call = update(
        &session,
        AgentUpdate::ToolCall {
            id: ToolCallId::new("p1"),
            title: "partitur-propose_children".to_owned(),
            kind: ToolKind::Other,
            status: ToolStatus::Pending,
            content: Vec::new(),
            locations: Vec::new(),
            raw_input: None,
            call_result: None,
            widget: None,
        },
    );
    let option = |id: &str, name: &str, kind| PermissionOption {
        id: PermissionOptionId::new(id),
        name: name.to_owned(),
        kind,
    };
    let asked = update(
        &session,
        AgentUpdate::PermissionRequested {
            id: PermissionId(0),
            tool_call_id: ToolCallId::new("p1"),
            title: "propose_children".to_owned(),
            kind: ToolKind::Other,
            options: vec![
                option("allow_once", "Allow", PermissionKind::AllowOnce),
                option("allow_always", "Always allow", PermissionKind::AllowAlways),
                option("reject_once", "Reject", PermissionKind::RejectOnce),
            ],
            name: Some("mcp__partitur__propose_children".to_owned()),
            locations: Vec::new(),
            partitur_tool: true,
            command: None,
        },
    );
    let expected = vec![update(&session, AgentUpdate::TurnStarted), call, asked];
    assert_eq!(fake.take(expected.len()), expected);
    session
}

/// The change ending the `orchestrates` script's call `p1` with `status` and `output`.
fn proposal_ended(session: &SessionId, status: ToolStatus, output: &str) -> BackendEvent {
    update(
        session,
        AgentUpdate::ToolCallUpdate {
            id: ToolCallId::new("p1"),
            title: None,
            kind: None,
            status: Some(status),
            content: Some(vec![ToolContent::Text(output.to_owned())]),
            raw_output: None,
            raw_input: None,
            call_result: None,
            widget: None,
        },
    )
}

#[test]
fn partitur_tools_are_flagged_on_v1() {
    let mut fake = copilot("orchestrates");
    let session = orchestrate_on_copilot(&mut fake);
    fake.backend
        .respond_permission(
            session.clone(),
            PermissionId(0),
            PermissionAnswer::Chosen(PermissionOptionId::new("reject_once")),
        )
        .expect("the answer is queued");
    assert_eq!(
        fake.take(2),
        [
            proposal_ended(&session, ToolStatus::Failed, "reject_once"),
            update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
        ]
    );
}

#[test]
fn a_v1_orchestrator_proposes_children() {
    let mut fake = copilot("orchestrates");
    let session = orchestrate_on_copilot(&mut fake);
    fake.backend
        .respond_permission(
            session.clone(),
            PermissionId(0),
            PermissionAnswer::Chosen(PermissionOptionId::new("allow_once")),
        )
        .expect("the answer is queued");
    let call = fake.next_call();
    assert_eq!(call.session, session);
    assert_eq!(call.tool, proposed_children().into());
    call.reply.send(Ok(PROPOSAL_RECORDED.into()));
    assert_eq!(
        fake.take(3),
        [
            proposal_ended(&session, ToolStatus::Completed, PROPOSAL_RECORDED),
            update(
                &session,
                AgentUpdate::AgentText(PROPOSAL_RECORDED.to_owned())
            ),
            update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
        ]
    );
}

/// The variable naming the folders Copilot reads instructions from.
const INSTRUCTIONS_DIRS_VAR: &str = "COPILOT_CUSTOM_INSTRUCTIONS_DIRS";
/// What a session is told when its folder could not be written.
const UNINSTRUCTED_NOTICE: &str = "Partitur's session folder could not be written; an agent that \
     reads its instructions from that folder gets them another way, and Gemini CLI runs without \
     Partitur's settings and policy";
/// The variable that makes a fake agent advertise that it takes a system prompt in the requests
/// that open a session (`on`) or not (`off`), whatever it does by itself.
const SYSTEM_PROMPT_VAR: &str = "PARTITUR_FAKE_SYSTEM_PROMPT";

/// The text of a session in `role` where the tool guide is part of it: the role's system text,
/// a line break and its tool guide.
fn text_with_guide(role: ToolRole) -> String {
    with_guide(&partitur_core::system_text(role), role)
}

/// `text`, a line break and the tool guide of `role`.
fn with_guide(text: &str, role: ToolRole) -> String {
    format!("{text}\n{}", partitur_core::tool_guide(role))
}

/// A folder of its own under the temporary folder, not yet created.
fn fresh_dir() -> PathBuf {
    std::env::temp_dir().join(format!("partitur-instructions-{}", SessionId::new()))
}

/// Removes the test's folder `root`, in which the backend prepared an instructions folder.
/// This process holds the lock of its run folder there until it exits, and Windows removes no
/// file opened without sharing its deletion, as the lock file is: there the lock file, and the
/// folders holding it, stay behind.
fn remove_prepared(root: &Path) {
    /// Windows' `ERROR_SHARING_VIOLATION`.
    const SHARING_VIOLATION: i32 = 32;
    match std::fs::remove_dir_all(root) {
        Err(error) if cfg!(windows) && error.raw_os_error() == Some(SHARING_VIOLATION) => {}
        removed => removed.expect("the folder is removed"),
    }
}

/// A folder that cannot be created, under a file, and the file to remove afterwards.
fn unwritable_dir() -> (PathBuf, PathBuf) {
    let blocker = fresh_dir();
    std::fs::write(&blocker, "a file, not a folder").expect("the blocker is written");
    (blocker.join("agent-instructions"), blocker)
}

/// The run folder of this process, which the backend runs in, under `dir`. It follows
/// `runtime::run_folder`, which is not public.
fn run_folder(dir: &Path) -> PathBuf {
    dir.join("sessions").join(std::process::id().to_string())
}

/// The folder under `dir` that holds the instructions of `session`'s only connection, `None`
/// without one. It is named after the session and the connection's number, which counts the
/// connections of the whole process, those of the other tests included.
fn session_folder(dir: &Path, session: &SessionId) -> Option<PathBuf> {
    let mut folders = std::fs::read_dir(run_folder(dir))
        .expect("the run folder is read")
        .map(|entry| entry.expect("the entry is read").path())
        .filter(|folder| folder.file_stem() == Some(session.to_string().as_ref()));
    let folder = folders.next();
    assert_eq!(folders.next(), None, "another connection has a folder too");
    folder
}

/// The folder [`session_folder`] finds, which has to be there.
fn open_folder(dir: &Path, session: &SessionId) -> PathBuf {
    session_folder(dir, session).expect("the session has a folder")
}

/// Waits until `path` is gone, failing the test when it is still there after [`WAIT`].
fn wait_until_gone(path: &Path) {
    let started = Instant::now();
    while path.exists() {
        assert!(
            started.elapsed() < WAIT,
            "{} is still there",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn the_instructions_folder_reaches_the_agent() {
    let root = fresh_dir();
    let dir = root.join("agent-instructions");
    let mut config = fake_copilot("instructions", vec![]);
    config.env = vec![(INSTRUCTIONS_DIRS_VAR.to_owned(), "/configured".to_owned())];
    config.instructions_dir = Some(dir.clone());
    let mut fake = Fake::with(only_claude(config));
    let (session, _) = create_on_copilot(&mut fake);
    fake.prompt(&session);
    let dir = open_folder(&dir, &session);
    let dir = dir.display();
    assert_eq!(
        fake.take(3),
        [
            update(&session, AgentUpdate::TurnStarted),
            update(
                &session,
                AgentUpdate::AgentText(format!(
                    "/configured,{dir}\n/configured: missing\n{dir}: exists"
                ))
            ),
            update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
        ]
    );
    remove_prepared(&root);
}

#[test]
fn a_backend_without_an_instructions_folder_names_none() {
    let mut fake = copilot("instructions");
    let (session, _) = create_on_copilot(&mut fake);
    fake.prompt(&session);
    let inherited = std::env::var(INSTRUCTIONS_DIRS_VAR).unwrap_or_default();
    let events = fake.take(3);
    let Some(BackendEvent::Update {
        update: AgentUpdate::AgentText(text),
        ..
    }) = events.get(1)
    else {
        panic!("no text: {events:?}");
    };
    assert_eq!(text.lines().next().unwrap_or_default(), inherited);
    // Only the inherited folders are listed: nothing is appended to them.
    let inherited_folders = inherited.split(',').filter(|dir| !dir.is_empty()).count();
    // The count alone says so: run inside a Partitur session, the inherited list may well
    // name an `agent-instructions` folder itself.
    assert_eq!(text.split('\n').count(), 1 + inherited_folders, "{text}");
}

#[test]
fn a_session_on_an_unprepared_folder_writes_no_folder_of_its_own() {
    // A folder in the lock file's place keeps the folder from being prepared, though a
    // connection's folder beside it could still be written.
    let root = fresh_dir();
    let dir = root.join("agent-instructions");
    let run = dir.join("sessions").join(std::process::id().to_string());
    std::fs::create_dir_all(run.join(".lock")).expect("the blocker is created");
    let mut agent = fake_agent("happy", Vec::new());
    agent.instructions_dir = Some(dir.clone());
    let mut fake = Fake::with(only_claude(agent));
    let session = fake.create();
    assert_eq!(
        fake.next(),
        update(
            &session,
            AgentUpdate::Notice(UNINSTRUCTED_NOTICE.to_owned())
        )
    );
    // Its run folder holds no lock, so the session runs uninstructed rather than from a folder
    // another Partitur could remove.
    assert_eq!(session_folder(&dir, &session), None);
    let left: Vec<_> = std::fs::read_dir(&run)
        .expect("the run folder is read")
        .map(|entry| entry.expect("the entry is read").file_name())
        .collect();
    assert_eq!(left, [".lock"]);
    std::fs::remove_dir_all(root).expect("the folder is removed");
}

#[test]
fn an_unwritable_instructions_folder_is_noticed_on_every_session() {
    let (dir, blocker) = unwritable_dir();
    let mut copilot = fake_copilot("happy", vec![]);
    copilot.instructions_dir = Some(dir.clone());
    let mut fake = Fake::with(only_claude(copilot));
    let (session, _) = create_on_copilot(&mut fake);
    assert_eq!(
        fake.next(),
        update(
            &session,
            AgentUpdate::Notice(UNINSTRUCTED_NOTICE.to_owned())
        )
    );
    // The v2 path tells its sessions too, also when the backends resolve after the start.
    let mut agent = fake_agent("happy", Vec::new());
    agent.instructions_dir = Some(dir);
    let mut fake = Fake::resolving(move || HashMap::from([(claude(), Ok(agent))]));
    let session = fake.create();
    assert_eq!(
        fake.next(),
        update(
            &session,
            AgentUpdate::Notice(UNINSTRUCTED_NOTICE.to_owned())
        )
    );
    std::fs::remove_file(blocker).expect("the blocker is removed");
}

#[test]
fn a_written_instructions_folder_brings_no_notice() {
    let root = fresh_dir();
    let mut copilot = fake_copilot("happy", vec![]);
    copilot.instructions_dir = Some(root.join("agent-instructions"));
    let mut fake = Fake::with(only_claude(copilot));
    let (session, _) = create_on_copilot(&mut fake);
    assert_nothing_more(&mut fake, &session);
    assert!(
        open_folder(&root.join("agent-instructions"), &session)
            .join("partitur.instructions.md")
            .is_file()
    );
    remove_prepared(&root);
}

#[test]
fn a_session_folder_holds_the_setups_instructions_while_open() {
    let root = fresh_dir();
    let dir = root.join("agent-instructions");
    let mut agent = fake_agent("happy", Vec::new());
    agent.instructions_dir = Some(dir.clone());
    let mut fake = Fake::with(only_claude(agent));
    let session = fake.create_with(SessionSetup {
        role: ToolRole::Child,
        instructions: "the session's own text".to_owned(),
    });
    let folder = open_folder(&dir, &session);
    // The file holds the guide too, though the agent here is one that reads no file.
    assert_eq!(
        std::fs::read_to_string(folder.join("partitur.instructions.md"))
            .expect("the session's instructions are written"),
        with_guide("the session's own text", ToolRole::Child)
    );
    fake.backend
        .close_session(session)
        .expect("the close is queued");
    wait_until_gone(&folder);
    assert!(dir.join("sessions").is_dir());
    remove_prepared(&root);
}

#[test]
fn an_ending_connection_leaves_a_newer_ones_folder() {
    let root = fresh_dir();
    let dir = root.join("agent-instructions");
    let mut agent = fake_agent("happy", Vec::new());
    agent.instructions_dir = Some(dir.clone());
    let mut fake = Fake::with(only_claude(agent));
    let session = SessionId::new();
    fake.create_on(RequestId(1), &session, &claude(), "fake-1");
    let first = open_folder(&dir, &session);
    assert!(first.join("partitur.instructions.md").is_file());
    // Reopening the session replaces its connection, which closes the first one.
    fake.create_on(RequestId(2), &session, &claude(), "fake-1");
    wait_until_gone(&first);
    assert_eq!(
        std::fs::read_to_string(open_folder(&dir, &session).join("partitur.instructions.md"))
            .expect("the newer connection's instructions stay"),
        text_with_guide(ToolRole::Plain)
    );
    remove_prepared(&root);
}

#[test]
fn an_unwritable_session_folder_marks_the_session_uninstructed() {
    let root = fresh_dir();
    let dir = root.join("agent-instructions");
    let mut agent = fake_agent("happy", Vec::new());
    agent.instructions_dir = Some(dir.clone());
    let mut fake = Fake::with(only_claude(agent));
    // The first session shows the folder was prepared, and brings no notice.
    let prepared = fake.create();
    assert_nothing_more_on_v2(&mut fake, &prepared);
    // A file in the place of the next connection's folder keeps it from being created. Its
    // number is one of the next: the other tests open connections in this process meanwhile.
    let last: u64 = open_folder(&dir, &prepared)
        .extension()
        .and_then(|number| number.to_str()?.parse().ok())
        .expect("the folder ends in the connection's number");
    let session = SessionId::new();
    for number in last + 1..=last + 1000 {
        let place = run_folder(&dir).join(format!("{session}.{number}"));
        std::fs::write(place, "a file, not a folder").expect("the blocker is written");
    }
    fake.create_on(RequestId(2), &session, &claude(), "fake-1");
    assert_eq!(
        fake.next(),
        update(
            &session,
            AgentUpdate::Notice(UNINSTRUCTED_NOTICE.to_owned())
        )
    );
    remove_prepared(&root);
}

/// The variable that renames the fake agents in their `initialize` answer.
const AGENT_NAME_VAR: &str = "PARTITUR_FAKE_AGENT_NAME";

/// The fake v1 agent playing `script` under the name `Other`, logging its requests to `log`:
/// an ACP v1 agent that is not Copilot.
fn other_v1(script: &str, log: &Path) -> AcpConfig {
    let mut config = fake_copilot(script, vec![]);
    config.env = vec![
        (AGENT_NAME_VAR.to_owned(), "Other".to_owned()),
        (LOG_VAR.to_owned(), log.display().to_string()),
    ];
    config
}

#[test]
fn generic_v1_agent_gets_no_copilot_quirks() {
    let log = method_log();
    let mut fake = Fake::with(only_claude(other_v1("subagent", &log)));
    let (session, config) = create_on_copilot(&mut fake);
    // Every agent is kept asking alike: `allow_all` is switched off on it too.
    assert_eq!(current(&config, "mode"), Some(AGENT_MODE));
    assert_eq!(current(&config, "allow_all"), Some("off"));
    fake.prompt(&session);
    // The subagent's update is shown, and Copilot's session events mean nothing: the turn
    // ends on the prompt's answer, with no background work.
    assert_eq!(
        fake.take(4),
        [
            update(&session, AgentUpdate::TurnStarted),
            update(
                &session,
                AgentUpdate::AgentText("from the subagent".to_owned())
            ),
            update(&session, AgentUpdate::AgentText("done".to_owned())),
            update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
        ]
    );
    assert_nothing_more(&mut fake, &session);
    let _ = std::fs::remove_file(log);
}

#[test]
fn generic_v1_agents_second_prompt_is_not_held() {
    let log = method_log();
    let mut fake = Fake::with(only_claude(other_v1("interrupts", &log)));
    let (session, _) = create_on_copilot(&mut fake);
    fake.prompt(&session);
    fake.prompt(&session);
    // Sent at once, the second prompt cancels the first, as `interrupts` does.
    let interrupted = update(
        &session,
        AgentUpdate::AgentText("Info: Operation cancelled by user".to_owned()),
    );
    let seen: Vec<BackendEvent> = std::iter::from_fn(|| Some(fake.next()))
        .take_while(|event| *event != interrupted)
        .take(10)
        .collect();
    assert!(
        seen.len() < 10,
        "the first prompt was not interrupted: {seen:?}"
    );
    assert_eq!(prompts(&log), 2, "both prompts reached the agent at once");
    let _ = std::fs::remove_file(log);
}

#[test]
fn generic_v1_agents_tool_titles_are_not_rewritten() {
    let log = method_log();
    let mut fake = Fake::with(only_claude(other_v1("orchestrates", &log)));
    let (session, _) = create_on_copilot(&mut fake);
    fake.prompt(&session);
    let expected = [
        update(&session, AgentUpdate::TurnStarted),
        update(
            &session,
            AgentUpdate::ToolCall {
                id: ToolCallId::new("p1"),
                title: "partitur-propose_children".to_owned(),
                kind: ToolKind::Other,
                status: ToolStatus::Pending,
                content: Vec::new(),
                locations: Vec::new(),
                raw_input: None,
                call_result: None,
                widget: None,
            },
        ),
    ];
    assert_eq!(fake.take(expected.len()), expected);
    // The title names no tool, so the request is not one about Partitur's own tools.
    let asked = fake.next();
    assert!(
        matches!(
            &asked,
            BackendEvent::Update {
                update: AgentUpdate::PermissionRequested {
                    name: None,
                    partitur_tool: false,
                    ..
                },
                ..
            }
        ),
        "unexpected event: {asked:?}"
    );
    let _ = std::fs::remove_file(log);
}

#[test]
fn generic_v1_orchestrator_starts_once() {
    let log = method_log();
    let mut fake = Fake::with(only_claude(other_v1("records-args", &log)));
    create_on_copilot_as(&mut fake, ToolRole::Orchestrator);
    // Not restarted without editing tools; kept asking as any agent is.
    assert_eq!(
        methods(&log),
        [
            "records-args",
            "initialize",
            "session/new",
            "session/set_config_option",
            "session/set_config_option"
        ]
    );
    let _ = std::fs::remove_file(log);
}

#[test]
fn generic_v1_agent_still_gets_the_instructions_folder() {
    // The instructions variable is set before the agent says who it is, so every agent gets it.
    let root = fresh_dir();
    let dir = root.join("agent-instructions");
    let log = method_log();
    let mut config = other_v1("instructions", &log);
    config
        .env
        .push((INSTRUCTIONS_DIRS_VAR.to_owned(), "/configured".to_owned()));
    config.instructions_dir = Some(dir.clone());
    let mut fake = Fake::with(only_claude(config));
    let (session, _) = create_on_copilot(&mut fake);
    fake.prompt(&session);
    let dir = open_folder(&dir, &session);
    let dir = dir.display();
    assert_eq!(
        fake.take(3),
        [
            update(&session, AgentUpdate::TurnStarted),
            update(
                &session,
                AgentUpdate::AgentText(format!(
                    "/configured,{dir}\n/configured: missing\n{dir}: exists"
                ))
            ),
            update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
        ]
    );
    remove_prepared(&root);
    let _ = std::fs::remove_file(log);
}

/// The fake v2 agent playing `script` under the name `Copilot`, with `env` added.
fn copilot_over_v2(script: &str, mut env: Vec<(String, String)>) -> AcpConfig {
    env.push((AGENT_NAME_VAR.to_owned(), "Copilot".to_owned()));
    fake_agent(script, env)
}

/// Checks that the next event of the v2 `fake` answers a model change asked for now.
fn assert_nothing_more_on_v2(fake: &mut Fake, session: &SessionId) {
    fake.backend
        .set_config(
            session.clone(),
            &ConfigId::new("model"),
            &ConfigValueId::new("opus"),
        )
        .expect("the change is queued");
    assert_eq!(
        fake.next(),
        update(
            session,
            AgentUpdate::ConfigOptions(fake_config("opus", "high"))
        )
    );
}

#[test]
fn copilot_over_v2_keeps_its_quirks() {
    let mut fake = Fake::with(only_claude(copilot_over_v2("copilot-events", vec![])));
    let session = fake.create();
    fake.prompt(&session);
    // The subagent's text is dropped, and the session events end the turn.
    let expected = copilot_turn(&session);
    assert_eq!(fake.take(expected.len()), expected);
    assert_nothing_more_on_v2(&mut fake, &session);
}

#[test]
fn copilot_over_v2_orchestrator_restarts_without_editing_tools() {
    let log = method_log();
    let env = vec![(LOG_VAR.to_owned(), log.display().to_string())];
    let mut fake = Fake::with(only_claude(copilot_over_v2("records-args", env)));
    fake.create_as(ToolRole::Orchestrator);
    assert_eq!(
        methods(&log),
        [
            "records-args",
            "initialize",
            "records-args",
            EXCLUDED_FOR_ORCHESTRATOR,
            "initialize",
        ]
    );
    let _ = std::fs::remove_file(log);
}

#[test]
fn copilot_over_v2_holds_a_prompt_while_one_is_unanswered() {
    let mut fake = Fake::with(only_claude(copilot_over_v2("answers-late", vec![])));
    let session = fake.create();
    fake.prompt(&session);
    fake.prompt(&session);
    // The second prompt goes out only once the first is answered, after its turn ended: two
    // whole turns, one after the other.
    let turn = [
        update(&session, AgentUpdate::TurnStarted),
        update(&session, AgentUpdate::AgentText("working…".to_owned())),
        update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
    ];
    let expected = [turn.clone(), turn].concat();
    assert_eq!(fake.take(expected.len()), expected);
    assert_nothing_more_on_v2(&mut fake, &session);
}

#[test]
fn a_v2_agent_that_is_not_copilot_gets_a_second_prompt_at_once() {
    let mut fake = Fake::start("answers-late");
    let session = fake.create();
    fake.prompt(&session);
    fake.prompt(&session);
    // The second prompt reaches the agent while the first turn works: its text streams into
    // that turn, which ends once.
    let working = update(&session, AgentUpdate::AgentText("working…".to_owned()));
    let expected = [
        update(&session, AgentUpdate::TurnStarted),
        working.clone(),
        working,
        update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
    ];
    assert_eq!(fake.take(expected.len()), expected);
    assert_nothing_more_on_v2(&mut fake, &session);
}

#[test]
fn a_v2_agent_that_is_not_copilot_gets_no_copilot_quirks() {
    let mut fake = Fake::start("copilot-events");
    let session = fake.create();
    fake.prompt(&session);
    // The subagent's text is shown, and the session events end nothing.
    assert_eq!(
        fake.take(3),
        [
            update(&session, AgentUpdate::TurnStarted),
            update(
                &session,
                AgentUpdate::AgentText("from the subagent".to_owned())
            ),
            update(&session, AgentUpdate::AgentText("done".to_owned())),
        ]
    );
    assert_nothing_more_on_v2(&mut fake, &session);
    // Nor is its orchestrator restarted.
    let log = method_log();
    let env = vec![(LOG_VAR.to_owned(), log.display().to_string())];
    let mut fake = Fake::with(only_claude(fake_agent("records-args", env)));
    fake.create_as(ToolRole::Orchestrator);
    assert_eq!(methods(&log), ["records-args", "initialize"]);
    let _ = std::fs::remove_file(log);
}

/// The agent the end-to-end test drives: `PARTITUR_E2E_COMMAND` with the whitespace-separated
/// `PARTITUR_E2E_ARGS`, or the pinned Claude Code adapter through `npx` when no command is set.
fn e2e_config() -> AcpConfig {
    let Some(command) = std::env::var_os("PARTITUR_E2E_COMMAND") else {
        return AcpConfig::default();
    };
    let args = std::env::var("PARTITUR_E2E_ARGS").unwrap_or_default();
    AcpConfig {
        command: PathBuf::from(command),
        args: args.split_whitespace().map(str::to_owned).collect(),
        ..AcpConfig::default()
    }
}

/// Runs a prompt through a real agent, the Claude Code adapter unless `PARTITUR_E2E_COMMAND`
/// names another (`PARTITUR_E2E_COMMAND=copilot PARTITUR_E2E_ARGS=--acp` for GitHub Copilot
/// CLI). Needs a logged-in agent and network access, so it only runs when asked for:
/// `PARTITUR_E2E=1 cargo test -- --ignored`.
#[test]
#[ignore = "drives a real agent; set PARTITUR_E2E=1 and pass --ignored"]
fn real_adapter_round_trip() {
    if std::env::var_os("PARTITUR_E2E").is_none() {
        return;
    }
    let mut real = Fake::with(only_claude(e2e_config()));
    let session = SessionId::new();
    real.backend
        .new_session(
            RequestId(1),
            session.clone(),
            &claude(),
            &at(std::env::temp_dir()),
            SessionSetup::for_role(ToolRole::Plain),
        )
        .expect("the create is queued");
    let created = real.next_within(E2E_WAIT);
    assert!(
        matches!(&created, BackendEvent::SessionCreated { session: s, .. } if *s == session),
        "unexpected event: {created:?}"
    );

    real.backend
        .prompt(
            session.clone(),
            vec![PromptContent::Text(
                "Reply with the single word pong and nothing else.".to_owned(),
            )],
        )
        .expect("the prompt is queued");
    let mut answer = String::new();
    loop {
        match real.next_within(E2E_WAIT) {
            BackendEvent::Update {
                update: AgentUpdate::AgentText(text),
                ..
            } => answer.push_str(&text),
            BackendEvent::Update {
                update: AgentUpdate::PermissionRequested { id, .. },
                ..
            } => real
                .backend
                .respond_permission(session.clone(), id, PermissionAnswer::Cancelled)
                .expect("the answer is queued"),
            BackendEvent::Update {
                update: AgentUpdate::TurnEnded(reason),
                ..
            } => {
                assert_eq!(reason, StopReason::EndTurn);
                break;
            }
            BackendEvent::Update { .. } => {}
            other => panic!("unexpected event: {other:?}"),
        }
    }
    assert!(
        answer.to_lowercase().contains("pong"),
        "unexpected answer: {answer}"
    );
}

/// Records, when dropped, whether the adapter whose pid the file holds is gone: the guard
/// stands in for the tool server, which must outlive the adapter.
#[cfg(unix)]
struct AdapterGone {
    pid_file: PathBuf,
    gone: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(unix)]
impl Drop for AdapterGone {
    fn drop(&mut self) {
        let pid = std::fs::read_to_string(&self.pid_file).expect("the adapter wrote its pid");
        let pid = pid.trim();
        // A killed child is a zombie until it is reaped, which `kill -0` counts as alive.
        let zombie = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", pid])
            .output()
            .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).trim().starts_with('Z'));
        let alive = std::process::Command::new("kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        self.gone
            .store(zombie || !alive, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(unix)]
#[test]
fn the_tool_guard_outlives_a_running_adapter() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = std::env::temp_dir().join(format!("partitur-guard-{}", SessionId::new()));
    std::fs::create_dir_all(&dir).expect("a folder for the pid");
    let pid_file = dir.join("pid");
    // The shell records its pid, then becomes the fake agent, so the pid is the adapter's.
    let adapter = AcpConfig {
        command: PathBuf::from("sh"),
        args: vec![
            "-c".to_owned(),
            "echo $$ > \"$1\"; exec \"$2\" env".to_owned(),
            "sh".to_owned(),
            pid_file.display().to_string(),
            env!("CARGO_BIN_EXE_fake-agent").to_owned(),
        ],
        env: Vec::new(),
        thinking_display: ThinkingDisplay::Summarized,
        instructions_dir: None,
        agent: None,
    };
    let gone = std::sync::Arc::new(AtomicBool::new(false));
    let guard = AdapterGone {
        pid_file,
        gone: gone.clone(),
    };
    let (backend, mut events) = AcpBackend::start(
        only_claude(adapter),
        |_: &SessionId, _: ToolRole| partitur_core::ToolEndpoint::default(),
        guard,
    )
    .expect("the backend starts");
    let waiter = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("the waiting runtime builds");
    backend
        .new_session(
            RequestId(1),
            SessionId::new(),
            &claude(),
            &at(cwd()),
            SessionSetup::for_role(ToolRole::Plain),
        )
        .expect("the create is queued");
    assert!(matches!(
        wait_for(&waiter, &mut events, WAIT),
        Some(BackendEvent::SessionCreated { .. })
    ));
    drop(backend);
    assert!(
        gone.load(Ordering::SeqCst),
        "the guard dropped while the adapter still ran"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// What the fake agent playing `records-opening` with `env` added to its environment logs when
/// a session with `setup` is created on it, and then when one is loaded on it, as
/// [`full_opening_log`] has it without the `cwd` and `mcpServers` lines.
fn opening_log(env: &[(&str, &str)], setup: &SessionSetup) -> Vec<String> {
    let mut logged = full_opening_log(env, setup);
    logged.retain(|line| !line.starts_with("cwd ") && !line.starts_with("mcpServers "));
    logged
}

/// Every line the fake agent playing `records-opening` with `env` added to its environment
/// logs when a session with `setup` is created on it, and then when one is loaded on it. Its
/// backend has an instructions folder, so that a checker can be opened.
fn full_opening_log(env: &[(&str, &str)], setup: &SessionSetup) -> Vec<String> {
    let log = method_log();
    let root = fresh_dir();
    let mut env: Vec<(String, String)> = env
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    env.push((LOG_VAR.to_owned(), log.display().to_string()));
    let mut agent = fake_agent("records-opening", env);
    agent.instructions_dir = Some(root.join("agent-instructions"));
    let mut fake = Fake::with(only_claude(agent));
    fake.create_with(setup.clone());
    fake.backend
        .load_session(
            RequestId(2),
            SessionId::new(),
            &claude(),
            &BackendSessionId::new("fake-1"),
            &at(cwd()),
            setup.clone(),
        )
        .expect("the load is queued");
    assert!(matches!(fake.next(), BackendEvent::SessionLoaded { .. }));
    let logged = methods(&log);
    let _ = std::fs::remove_file(log);
    drop(fake);
    remove_prepared(&root);
    logged
}

/// The setup of a child session whose system text is `the child's own text`.
fn child_setup() -> SessionSetup {
    SessionSetup {
        role: ToolRole::Child,
        instructions: "the child's own text".to_owned(),
    }
}

/// The line the fake agents log for a standard system prompt that appends `text` alone.
fn appended(text: &str) -> String {
    format!("systemPrompt append {}", serde_json::json!([text]))
}

#[test]
fn claudes_adapter_is_opened_with_the_system_text() {
    // Claude Code shows its model the tool server's instructions, so the guide is not sent
    // a second time.
    let append = appended("the child's own text");
    assert_eq!(
        opening_log(&[], &child_setup()),
        ["session/new", &append, "session/resume", &append]
    );
}

#[test]
fn an_unknown_agent_that_takes_a_system_prompt_gets_the_guide_in_it() {
    let append = appended(&with_guide("the child's own text", ToolRole::Child));
    assert_eq!(
        opening_log(&[(AGENT_NAME_VAR, "Other")], &child_setup()),
        ["session/new", &append, "session/resume", &append]
    );
}

#[test]
fn an_older_claude_adapter_is_opened_without_a_system_prompt() {
    assert_eq!(
        opening_log(&[(SYSTEM_PROMPT_VAR, "off")], &child_setup()),
        ["session/new", "session/resume"]
    );
}

#[test]
fn claudes_adapter_keeps_an_orchestrators_bash_in_its_folder() {
    let setup = SessionSetup {
        role: ToolRole::Orchestrator,
        instructions: "plan".to_owned(),
    };
    let options = r#"claudeCode.options {"env":{"CLAUDE_BASH_MAINTAIN_PROJECT_WORKING_DIR":"1"}}"#;
    let append = appended("plan");
    assert_eq!(
        opening_log(&[], &setup),
        [
            "session/new",
            options,
            &append,
            "session/resume",
            options,
            &append
        ]
    );
}

fn checker_setup() -> SessionSetup {
    SessionSetup {
        role: ToolRole::Checker,
        instructions: String::new(),
    }
}

#[test]
fn claude_opens_a_checker_with_no_tools_in_an_empty_folder() {
    let logged = full_opening_log(&[], &checker_setup());
    let options = r#"claudeCode.options {"env":{"ENABLE_CLAUDEAI_MCP_SERVERS":"false"},"persistSession":false,"settingSources":[],"strictMcpConfig":true,"tools":[]}"#;
    let lines = |method: &str| -> Vec<String> {
        let start = logged.iter().position(|line| line == method).expect(method);
        logged[start..]
            .iter()
            .take_while(|line| line.as_str() == method || !line.starts_with("session/"))
            .cloned()
            .collect()
    };
    for method in ["session/new", "session/resume"] {
        let opening = lines(method);
        assert!(opening.iter().any(|line| line == options), "{opening:?}");
        assert!(opening.iter().any(|line| line == "mcpServers 0"));
        assert!(!opening.iter().any(|line| line.starts_with("systemPrompt")));
        let folder = opening
            .iter()
            .find_map(|line| line.strip_prefix("cwd "))
            .expect("the folder is logged");
        assert!(Path::new(folder).ends_with("work"), "{folder}");
        assert_ne!(Path::new(folder), cwd());
    }
}

#[test]
fn a_checkers_folder_goes_with_its_session() {
    let root = fresh_dir();
    let dir = root.join("agent-instructions");
    let mut agent = fake_agent("happy", Vec::new());
    agent.instructions_dir = Some(dir.clone());
    let mut fake = Fake::with(only_claude(agent));
    let session = fake.create_with(checker_setup());
    let work = open_folder(&dir, &session).join("work");
    assert!(work.is_dir(), "{work:?}");
    assert_eq!(std::fs::read_dir(&work).expect("readable").count(), 0);
    fake.backend
        .close_session(session.clone())
        .expect("the close is queued");
    wait_until_gone(&work);
    remove_prepared(&root);
}

#[test]
fn a_checker_without_a_session_folder_fails() {
    let log = method_log();
    let mut fake = logging("records-opening", &log);
    fake.backend
        .new_session(
            RequestId(1),
            SessionId::new(),
            &claude(),
            &at(cwd()),
            checker_setup(),
        )
        .expect("the create is queued");
    let BackendEvent::RequestFailed {
        error: SessionFailure::RequestFailed(text),
        ..
    } = fake.next()
    else {
        panic!("the checker was not refused");
    };
    assert!(text.contains("needs an empty folder"), "{text}");
    assert!(!methods(&log).iter().any(|line| line == "session/new"));
    let _ = std::fs::remove_file(log);
}

#[test]
fn a_generic_agent_refuses_the_checker_role() {
    let root = fresh_dir();
    let name = (AGENT_NAME_VAR.to_owned(), "other".to_owned());
    let mut agent = fake_agent("happy", vec![name]);
    agent.instructions_dir = Some(root.join("agent-instructions"));
    let mut fake = Fake::with(only_claude(agent));
    fake.backend
        .new_session(
            RequestId(1),
            SessionId::new(),
            &claude(),
            &at(cwd()),
            checker_setup(),
        )
        .expect("the create is queued");
    let BackendEvent::RequestFailed {
        error: SessionFailure::RequestFailed(text),
        ..
    } = fake.next()
    else {
        panic!("the checker was not refused");
    };
    assert!(
        text.contains("only Claude Code can check commands"),
        "{text}"
    );
    drop(fake);
    remove_prepared(&root);
}

/// The line the fake v1 agent's `opencode-` scripts log their `OPENCODE_CONFIG_CONTENT` on.
const OPENCODE_CONFIG_LINE: &str = "OPENCODE_CONFIG_CONTENT ";

/// A backend whose only adapter is the fake v1 agent playing the opencode script `script`,
/// logging to `log`, with `env` added to its environment.
fn opencode(script: &str, log: &Path, env: Vec<(String, String)>) -> Fake {
    let mut config = fake_copilot(script, vec![]);
    config.env = env;
    config
        .env
        .push((LOG_VAR.to_owned(), log.display().to_string()));
    Fake::with(only_claude(config))
}

/// The `OPENCODE_CONFIG_CONTENT` the fake opencode logged to `log` on each of its starts.
fn logged_opencode_configs(log: &Path) -> Vec<serde_json::Value> {
    methods(log)
        .iter()
        .filter_map(|line| line.strip_prefix(OPENCODE_CONFIG_LINE))
        .map(|content| serde_json::from_str(content).expect("the logged config is JSON"))
        .collect()
}

/// The effect of the last rule for `action` in the `permissions` list of the opencode
/// configuration `config`: the rule opencode decides by, Partitur's coming last.
fn last_rule(config: &serde_json::Value, action: &str) -> serde_json::Value {
    config["permissions"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .find(|rule| rule["action"] == action)
        .map(|rule| rule["effect"].clone())
        .unwrap_or_default()
}

/// The one `OPENCODE_CONFIG_CONTENT` the fake opencode logged to `log`: it started once.
fn logged_opencode_config(log: &Path) -> serde_json::Value {
    let mut configs = logged_opencode_configs(log);
    assert_eq!(configs.len(), 1, "the agent started once: {configs:?}");
    configs.remove(0)
}

/// The fake opencode's pending `shell` call `t1`.
fn opencode_call(session: &SessionId) -> BackendEvent {
    update(
        session,
        AgentUpdate::ToolCall {
            id: ToolCallId::new("t1"),
            title: "shell".to_owned(),
            kind: ToolKind::Execute,
            status: ToolStatus::Pending,
            content: Vec::new(),
            locations: Vec::new(),
            raw_input: None,
            call_result: None,
            widget: None,
        },
    )
}

/// The permission request the fake opencode sends about its `shell` call.
fn opencode_permission(session: &SessionId) -> BackendEvent {
    let option = |id: &str, name: &str, kind| PermissionOption {
        id: PermissionOptionId::new(id),
        name: name.to_owned(),
        kind,
    };
    update(
        session,
        AgentUpdate::PermissionRequested {
            id: PermissionId(0),
            tool_call_id: ToolCallId::new("t1"),
            title: "echo hi > a.txt".to_owned(),
            kind: ToolKind::Execute,
            options: vec![
                option("once", "Allow once", PermissionKind::AllowOnce),
                option("always", "Always allow", PermissionKind::AllowAlways),
                option("reject", "Reject", PermissionKind::RejectOnce),
            ],
            name: Some("shell".to_owned()),
            locations: Vec::new(),
            partitur_tool: false,
            command: None,
        },
    )
}

#[test]
fn opencode_is_kept_asking_without_a_notice() {
    let log = method_log();
    let mut fake = opencode("opencode-asks", &log, vec![]);
    let (session, config) = create_on_copilot(&mut fake);
    assert_eq!(config_ids(&config), ["model", "effort", "mode"]);
    assert_eq!(current(&config, "mode"), Some("build"));
    // A notice would come before the turn starts.
    fake.prompt(&session);
    assert_eq!(fake.next(), update(&session, AgentUpdate::TurnStarted));
    let config = logged_opencode_config(&log);
    for (key, action) in [
        ("edit", "edit"),
        ("bash", "shell"),
        ("webfetch", "webfetch"),
        ("websearch", "websearch"),
        ("external_directory", "external_directory"),
        ("task", "subagent"),
    ] {
        assert_eq!(last_rule(&config, action), "ask", "{action}");
        assert_eq!(config["agent"]["build"]["permission"][key], "ask", "{key}");
    }
    assert_eq!(last_rule(&config, "question"), "deny");
    assert_eq!(config["permission"]["*"], "ask");
    let endpoint = fake.endpoints.endpoint(&session, ToolRole::Plain);
    assert_eq!(
        config["mcp"]["partitur"],
        serde_json::json!({
            "type": "remote",
            "url": endpoint.url,
            "codemode": false,
            "oauth": false,
            "headers": {"Authorization": endpoint.bearer()},
        })
    );
    assert!(
        endpoint.url.starts_with("http://127.0.0.1:"),
        "the tools URL: {}",
        endpoint.url
    );
    // Nothing is switched to keep it asking.
    assert!(
        !methods(&log).contains(&"session/set_config_option".to_owned()),
        "{:?}",
        methods(&log)
    );
    let _ = std::fs::remove_file(log);
}

#[test]
fn an_orchestrators_opencode_is_denied_editing_and_commands() {
    let log = method_log();
    let mut fake = opencode("opencode-asks", &log, vec![]);
    create_on_copilot_as(&mut fake, ToolRole::Orchestrator);
    let config = logged_opencode_config(&log);
    for (key, action) in [("edit", "edit"), ("bash", "shell"), ("task", "subagent")] {
        assert_eq!(last_rule(&config, action), "deny", "{action}");
        assert_eq!(
            config["agent"]["general"]["permission"][key], "deny",
            "{key}"
        );
    }
    assert_eq!(last_rule(&config, "webfetch"), "ask");
    assert_eq!(
        methods(&log)
            .iter()
            .filter(|line| *line == "initialize")
            .count(),
        1,
        "no restart: {:?}",
        methods(&log)
    );
    let _ = std::fs::remove_file(log);
}

/// Runs a turn of the fake opencode's `opencode-asks`, answers its permission request with
/// `answer` and checks that the call ends with `status` and `output` and the turn with
/// `reason`.
fn answer_opencode_permission(answer: &str, status: ToolStatus, output: &str, reason: StopReason) {
    let log = method_log();
    let mut fake = opencode("opencode-asks", &log, vec![]);
    let (session, _) = create_on_copilot(&mut fake);
    fake.prompt(&session);
    let expected = vec![
        update(&session, AgentUpdate::TurnStarted),
        opencode_call(&session),
        opencode_permission(&session),
    ];
    assert_eq!(fake.take(expected.len()), expected);
    fake.backend
        .respond_permission(
            session.clone(),
            PermissionId(0),
            PermissionAnswer::Chosen(PermissionOptionId::new(answer)),
        )
        .expect("the answer is queued");
    assert_eq!(
        fake.take(2),
        [
            update(
                &session,
                AgentUpdate::ToolCallUpdate {
                    id: ToolCallId::new("t1"),
                    title: None,
                    kind: None,
                    status: Some(status),
                    content: Some(vec![ToolContent::Text(output.to_owned())]),
                    raw_output: None,
                    raw_input: None,
                    call_result: None,
                    widget: None,
                },
            ),
            update(&session, AgentUpdate::TurnEnded(reason)),
        ]
    );
    let _ = std::fs::remove_file(log);
}

#[test]
fn opencode_asks_before_running_a_command() {
    answer_opencode_permission(
        "reject",
        ToolStatus::Failed,
        "reject",
        StopReason::Cancelled,
    );
    answer_opencode_permission("once", ToolStatus::Completed, "hi", StopReason::EndTurn);
}

#[test]
fn opencodes_retries_show_as_a_notice() {
    let log = method_log();
    let mut fake = opencode("opencode-retries", &log, vec![]);
    let (session, _) = create_on_copilot(&mut fake);
    fake.prompt(&session);
    assert_eq!(
        fake.take(2),
        [
            update(&session, AgentUpdate::TurnStarted),
            update(
                &session,
                AgentUpdate::Notice(
                    "The model is unreachable, retrying (attempt 1): Cannot connect to API: \
                     ECONNREFUSED"
                        .to_owned()
                )
            ),
        ]
    );
    // The clearing update shows nothing: the next event is the failed turn.
    let failed = fake.next();
    assert!(
        matches!(
            &failed,
            BackendEvent::Update { session: s, update: AgentUpdate::Failed(error) }
                if *s == session && error.contains("ECONNREFUSED")
        ),
        "unexpected event: {failed:?}"
    );
    let _ = std::fs::remove_file(log);
}

#[test]
fn a_configured_opencode_config_keeps_its_model() {
    let log = method_log();
    let env = vec![(
        "OPENCODE_CONFIG_CONTENT".to_owned(),
        r#"{"model":"local/model"}"#.to_owned(),
    )];
    let mut fake = opencode("opencode-asks", &log, env);
    create_on_copilot(&mut fake);
    let config = logged_opencode_config(&log);
    assert_eq!(config["model"], "local/model");
    assert_eq!(last_rule(&config, "shell"), "ask");
    assert_eq!(config["agent"]["plan"]["permission"]["bash"], "ask");
    let _ = std::fs::remove_file(log);
}

#[test]
fn an_opencode_config_change_reports_the_new_options_or_the_refusal() {
    let log = method_log();
    let mut fake = opencode("opencode-asks", &log, vec![]);
    let (session, _) = create_on_copilot(&mut fake);
    let set = |fake: &Fake, option: &str, value: &str| {
        fake.backend
            .set_config(
                session.clone(),
                &ConfigId::new(option),
                &ConfigValueId::new(value),
            )
            .expect("the change is queued");
    };
    for (option, value) in [
        ("model", "local/model"),
        ("effort", "low"),
        ("mode", "plan"),
    ] {
        set(&fake, option, value);
        let changed = fake.next();
        let BackendEvent::Update {
            update: AgentUpdate::ConfigOptions(config),
            ..
        } = &changed
        else {
            panic!("unexpected event: {changed:?}");
        };
        assert_eq!(current(config, option), Some(value), "{option}");
    }
    for (refused_option, refused_value) in [
        ("model", "gpt-5"),
        ("effort", "max"),
        ("mode", "autopilot"),
        ("allow_all", "off"),
    ] {
        set(&fake, refused_option, refused_value);
        let refused = fake.next();
        assert!(
            matches!(
                &refused,
                BackendEvent::Update {
                    session: s,
                    update: AgentUpdate::ConfigRejected { option, value, error },
                } if *s == session
                    && option.as_str() == refused_option
                    && value.as_str() == refused_value
                    && error.contains("refusing")
            ),
            "unexpected event: {refused:?}"
        );
    }
    let _ = std::fs::remove_file(log);
}

/// The line the fake Gemini CLI logs with the settings file it was pointed at.
const GEMINI_SETTINGS_PATH_LINE: &str = "GEMINI_CLI_SYSTEM_SETTINGS_PATH ";
/// The line the fake Gemini CLI logs with that file's content, as one line of JSON.
const GEMINI_SETTINGS_LINE: &str = "GEMINI_SETTINGS ";

/// The instructions folder of a backend that logs to `log`, beside the log.
fn instructions_beside(log: &Path) -> PathBuf {
    log.with_extension("instructions")
}

/// A backend whose only adapter is the fake Gemini CLI or Antigravity CLI playing `script`,
/// logging to `log`, with `env` added to its environment, and Partitur's instructions written
/// to a folder of its own beside the log ([`instructions_beside`]).
fn google(script: &str, log: &Path, env: Vec<(String, String)>) -> Fake {
    google_with_args(&[script], log, env)
}

/// Like [`google`], with `args` as the backend's arguments, the script's name first.
fn google_with_args(args: &[&str], log: &Path, env: Vec<(String, String)>) -> Fake {
    let dir = instructions_beside(log);
    partitur_backend_acp::prepare_instructions(&dir).expect("the instructions folder is prepared");
    google_instructed_in(args, log, env, dir)
}

/// Like [`google_with_args`], with `dir` as the instructions folder, which the backend writes
/// as it starts.
fn google_instructed_in(
    args: &[&str],
    log: &Path,
    env: Vec<(String, String)>,
    dir: PathBuf,
) -> Fake {
    let mut env = env;
    env.push((LOG_VAR.to_owned(), log.display().to_string()));
    let config = AcpConfig {
        command: PathBuf::from(env!("CARGO_BIN_EXE_fake-google")),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        env,
        thinking_display: ThinkingDisplay::Summarized,
        instructions_dir: Some(dir),
        agent: None,
    };
    Fake::with(only_claude(config))
}

/// Removes the log of a [`google`] backend and its instructions folder.
fn remove_google_files(log: &Path) {
    let _ = std::fs::remove_file(log);
    let _ = std::fs::remove_dir_all(instructions_beside(log));
}

/// Creates a session on the fake Gemini CLI, checks that it was reported as `gm-1`, and returns
/// it with the config it was reported with.
fn create_on_gemini(fake: &mut Fake) -> (SessionId, Vec<ConfigOption>) {
    create_on_google_as(fake, ToolRole::Plain)
}

/// Like [`create_on_gemini`], for a session in `role`; the fake Antigravity CLI reports the
/// same id.
fn create_on_google_as(fake: &mut Fake, role: ToolRole) -> (SessionId, Vec<ConfigOption>) {
    let session = SessionId::new();
    fake.backend
        .new_session(
            RequestId(1),
            session.clone(),
            &claude(),
            &at(cwd()),
            SessionSetup::for_role(role),
        )
        .expect("the create is queued");
    let BackendEvent::SessionCreated {
        request,
        session: created,
        backend_session,
        config,
    } = fake.next()
    else {
        panic!("the session was not created");
    };
    assert_eq!(
        (request, created, backend_session),
        (RequestId(1), session.clone(), BackendSessionId::new("gm-1"))
    );
    (session, config)
}

/// Asks `fake` to set the option `option` of `session` to `value`.
fn set_option(fake: &Fake, session: &SessionId, option: &str, value: &str) {
    fake.backend
        .set_config(
            session.clone(),
            &ConfigId::new(option),
            &ConfigValueId::new(value),
        )
        .expect("the change is queued");
}

/// The config the next event of `fake` reports as changed, failing the test on any other.
fn changed_config(fake: &mut Fake) -> Vec<ConfigOption> {
    let changed = fake.next();
    let BackendEvent::Update {
        update: AgentUpdate::ConfigOptions(config),
        ..
    } = changed
    else {
        panic!("unexpected event: {changed:?}");
    };
    config
}

/// The events of a turn of the fake Gemini CLI's `gemini-asks`: its `[MODE_UPDATE]` message
/// shows nothing, its retry a warning, and its call of `show_svg` is named as Partitur's.
fn gemini_turn(session: &SessionId) -> Vec<BackendEvent> {
    vec![
        update(session, AgentUpdate::TurnStarted),
        update(
            session,
            AgentUpdate::Notice(
                "The model is unreachable, retrying: [Retry 1/3] fetch failed. Retrying in 5s..."
                    .to_owned(),
            ),
        ),
        update(
            session,
            AgentUpdate::ToolCall {
                id: ToolCallId::new("t1"),
                title: "mcp__partitur__show_svg".to_owned(),
                kind: ToolKind::Other,
                status: ToolStatus::Pending,
                content: Vec::new(),
                locations: Vec::new(),
                raw_input: None,
                call_result: None,
                widget: None,
            },
        ),
        update(
            session,
            AgentUpdate::ToolCallUpdate {
                id: ToolCallId::new("t1"),
                title: None,
                kind: None,
                status: Some(ToolStatus::Completed),
                content: Some(vec![ToolContent::Text("ok".to_owned())]),
                raw_output: None,
                raw_input: None,
                call_result: None,
                widget: None,
            },
        ),
        update(session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
    ]
}

#[test]
fn gemini_is_switched_to_asking_without_a_notice() {
    let log = method_log();
    let mut fake = google("gemini-autoedit", &log, vec![]);
    let (session, config) = create_on_gemini(&mut fake);
    // The legacy modes are shown as the `mode` option, switched to asking.
    assert_eq!(config_ids(&config), ["mode"]);
    assert_eq!(current(&config, "mode"), Some("default"));
    let log_lines = methods(&log);
    for line in ["opened in autoEdit", "session/set_mode default"] {
        assert!(
            log_lines.contains(&line.to_owned()),
            "{line}: {log_lines:?}"
        );
    }
    // A notice would come before the turn starts.
    fake.prompt(&session);
    assert_eq!(fake.next(), update(&session, AgentUpdate::TurnStarted));
    remove_google_files(&log);
}

#[test]
fn gemini_gets_the_settings_of_its_sessions_folder() {
    let log = method_log();
    let mut fake = google("gemini-asks", &log, vec![]);
    create_on_gemini(&mut fake);
    let lines = methods(&log);
    let path = lines
        .iter()
        .find_map(|line| line.strip_prefix(GEMINI_SETTINGS_PATH_LINE))
        .expect("the settings path is logged");
    // The settings file is the one in the connection's own folder.
    let path = Path::new(path);
    assert_eq!(
        path.file_name(),
        Some("gemini-settings.json".as_ref()),
        "{}",
        path.display()
    );
    // It lies in the connection's folder in this process's run folder under `sessions`.
    let above = path
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .and_then(Path::file_name);
    assert_eq!(above, Some("sessions".as_ref()), "{}", path.display());
    let content = lines
        .iter()
        .find_map(|line| line.strip_prefix(GEMINI_SETTINGS_LINE))
        .expect("the settings are logged");
    let settings: serde_json::Value = serde_json::from_str(content).expect("the settings are JSON");
    let policies = settings["adminPolicyPaths"]
        .as_array()
        .expect("the settings name the policy");
    assert!(
        policies.iter().any(|policy| policy
            .as_str()
            .is_some_and(|policy| policy.ends_with("gemini-policy.toml"))),
        "{settings}"
    );
    assert_eq!(settings["security"]["disableYoloMode"], true);
    remove_google_files(&log);
}

#[test]
fn gemini_refuses_yolo_and_the_session_goes_on() {
    let log = method_log();
    let mut fake = google("gemini-asks", &log, vec![]);
    let (session, _) = create_on_gemini(&mut fake);
    set_option(&fake, &session, "mode", "yolo");
    let refused = fake.next();
    assert!(
        matches!(
            &refused,
            BackendEvent::Update {
                session: s,
                update: AgentUpdate::ConfigRejected { option, value, error },
            } if *s == session
                && option.as_str() == "mode"
                && value.as_str() == "yolo"
                && error.contains("YOLO mode is disabled")
        ),
        "unexpected event: {refused:?}"
    );
    // So is a mode the agent does not offer.
    set_option(&fake, &session, "mode", "plan");
    let refused = fake.next();
    assert!(
        matches!(
            &refused,
            BackendEvent::Update {
                update: AgentUpdate::ConfigRejected { value, error, .. },
                ..
            } if value.as_str() == "plan" && error.contains("no mode plan")
        ),
        "unexpected event: {refused:?}"
    );
    // An accepted mode is reported as the option's change.
    set_option(&fake, &session, "mode", "autoEdit");
    let config = changed_config(&mut fake);
    assert_eq!(config_ids(&config), ["mode"]);
    assert_eq!(current(&config, "mode"), Some("autoEdit"));
    fake.prompt(&session);
    let turn = gemini_turn(&session);
    assert_eq!(fake.take(turn.len()), turn);
    remove_google_files(&log);
}

#[test]
fn geminis_drawing_is_recognised() {
    let log = method_log();
    let mut fake = google("gemini-asks", &log, vec![]);
    let (session, _) = create_on_gemini(&mut fake);
    fake.prompt(&session);
    let turn = gemini_turn(&session);
    assert_eq!(fake.take(turn.len()), turn);
    remove_google_files(&log);
}

#[test]
fn geminis_mode_update_is_hidden_and_retry_warns() {
    let log = method_log();
    let mut fake = google("gemini-asks", &log, vec![]);
    let (session, _) = create_on_gemini(&mut fake);
    fake.prompt(&session);
    let turn = gemini_turn(&session);
    // Nothing comes between the turn's start and the warning: the message is hidden.
    assert_eq!(fake.take(2), turn[..2]);
    remove_google_files(&log);
}

#[test]
fn geminis_own_mode_changes_are_followed_with_its_whole_config() {
    let log = method_log();
    let mut fake = google("gemini-switches", &log, vec![]);
    // The agent reports the switch to asking while the session is still being opened.
    let (session, config) = create_on_gemini(&mut fake);
    assert_eq!(config_ids(&config), ["mode"]);
    assert_eq!(current(&config, "mode"), Some("default"));
    fake.prompt(&session);
    assert_eq!(fake.next(), update(&session, AgentUpdate::TurnStarted));
    // A config the agent reports keeps the legacy modes folded in.
    let config = changed_config(&mut fake);
    assert_eq!(config_ids(&config), ["model", "mode"]);
    assert_eq!(current(&config, "mode"), Some("default"));
    // A mode the agent changes itself is reported with the rest of the config.
    let config = changed_config(&mut fake);
    assert_eq!(config_ids(&config), ["model", "mode"]);
    assert_eq!(current(&config, "model"), Some("gemini-2.5-pro"));
    assert_eq!(current(&config, "mode"), Some("autoEdit"));
    assert_eq!(
        fake.next(),
        update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn))
    );
    remove_google_files(&log);
}

#[test]
fn a_permission_gemini_asks_for_a_tool_titled_as_partiturs_is_asked_of_the_user() {
    let log = method_log();
    let mut fake = google("gemini-permits", &log, vec![]);
    let (session, _) = create_on_gemini(&mut fake);
    fake.prompt(&session);
    assert_eq!(fake.next(), update(&session, AgentUpdate::TurnStarted));
    // The call is shown under Partitur's name, so the drawing shows.
    let BackendEvent::Update {
        update: AgentUpdate::ToolCall { title, .. },
        ..
    } = fake.next()
    else {
        panic!("no tool call");
    };
    assert_eq!(title, "mcp__partitur__show_svg");
    // But the guessed name never reaches the permission: the user is asked.
    let asked = fake.next();
    let BackendEvent::Update {
        update:
            AgentUpdate::PermissionRequested {
                id,
                name,
                partitur_tool,
                title,
                ..
            },
        ..
    } = asked
    else {
        panic!("unexpected event: {asked:?}");
    };
    assert!(!partitur_tool);
    assert_eq!(name, None);
    assert_eq!(title, r#"show_svg({"svg":"<svg/>"})"#);
    fake.backend
        .respond_permission(
            session.clone(),
            id,
            PermissionAnswer::Chosen(PermissionOptionId::new("proceed_once")),
        )
        .expect("the answer is queued");
    // The fake completes the call with the answer it got: the user's.
    let ended = fake.next();
    let BackendEvent::Update {
        update:
            AgentUpdate::ToolCallUpdate {
                status: Some(ToolStatus::Completed),
                content: Some(content),
                ..
            },
        ..
    } = &ended
    else {
        panic!("unexpected event: {ended:?}");
    };
    assert!(
        matches!(content.as_slice(), [ToolContent::Text(text)] if text.contains("proceed_once")),
        "{content:?}"
    );
    assert_eq!(
        fake.next(),
        update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn))
    );
    remove_google_files(&log);
}

/// The script and arguments of a fake Antigravity CLI started as `agy acp --process-per-session`.
const AGY_ARGS: [&str; 3] = ["antigravity-asks", "acp", "--process-per-session"];
/// What the fake Google agents log a prompt's content blocks after, as one line of JSON.
const PROMPT_BLOCKS_LINE: &str = "PROMPT_BLOCKS ";
/// What it logs its arguments after, the script's name left out, as one line of JSON.
const ARGS_LINE: &str = "ARGS ";
/// The notice a session shows when its agent offers no way to keep it asking.
const NO_ASKING_NOTICE: &str =
    "this agent offers no default (ask) mode; permissions follow the agent's own policy";

/// The content blocks of each prompt a fake Google agent logged to `log`, oldest first.
fn prompt_blocks(log: &Path) -> Vec<Vec<serde_json::Value>> {
    methods(log)
        .iter()
        .filter_map(|line| line.strip_prefix(PROMPT_BLOCKS_LINE))
        .map(|blocks| serde_json::from_str(blocks).expect("the blocks are JSON"))
        .collect()
}

/// The arguments each start of the fake Antigravity CLI logged to `log`, oldest first.
fn started_with(log: &Path) -> Vec<Vec<String>> {
    methods(log)
        .iter()
        .filter_map(|line| line.strip_prefix(ARGS_LINE))
        .map(|args| serde_json::from_str(args).expect("the arguments are JSON"))
        .collect()
}

/// Prompts `session` and waits until its turn ends.
fn prompt_and_wait(fake: &mut Fake, session: &SessionId) {
    fake.prompt(session);
    let ended = update(session, AgentUpdate::TurnEnded(StopReason::EndTurn));
    while fake.next() != ended {}
}

#[test]
fn antigravitys_first_prompt_carries_the_instructions() {
    let log = method_log();
    let mut fake = google_with_args(&AGY_ARGS, &log, vec![]);
    let (session, config) = create_on_google_as(&mut fake, ToolRole::Plain);
    // Its options are the model and the thinking effort, and no mode.
    assert_eq!(config_ids(&config), ["model", "thinking"]);
    prompt_and_wait(&mut fake, &session);
    prompt_and_wait(&mut fake, &session);
    let blocks = prompt_blocks(&log);
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0].len(), 2);
    // Antigravity CLI reads no file of Partitur's and takes no system prompt.
    assert_eq!(blocks[0][0]["text"], text_with_guide(ToolRole::Plain));
    assert_eq!(blocks[0][1]["text"], "hi");
    assert_eq!(blocks[1].len(), 1);
    assert_eq!(blocks[1][0]["text"], "hi");
    assert!(!system_prompt_logged(&log));
    remove_google_files(&log);
}

/// Whether a fake logged a standard system prompt to `log`.
fn system_prompt_logged(log: &Path) -> bool {
    methods(log)
        .iter()
        .any(|line| line.starts_with("systemPrompt"))
}

/// Loads the session `gm-1` on the fake Google agent as another session of Partitur's and
/// waits until it is reported.
fn load_on_google(fake: &mut Fake) -> SessionId {
    let session = SessionId::new();
    fake.backend
        .load_session(
            RequestId(2),
            session.clone(),
            &claude(),
            &BackendSessionId::new("gm-1"),
            &at(cwd()),
            SessionSetup::for_role(ToolRole::Plain),
        )
        .expect("the load is queued");
    while !matches!(fake.next(), BackendEvent::SessionLoaded { session: loaded, .. } if loaded == session)
    {
    }
    session
}

#[test]
fn an_antigravity_that_takes_a_system_prompt_gets_it_on_new_and_load() {
    let log = method_log();
    let on = vec![(SYSTEM_PROMPT_VAR.to_owned(), "on".to_owned())];
    let mut fake = google_with_args(&AGY_ARGS, &log, on);
    let (session, _) = create_on_google_as(&mut fake, ToolRole::Plain);
    prompt_and_wait(&mut fake, &session);
    load_on_google(&mut fake);
    let lines = methods(&log);
    let after = |method: &str| {
        let at = lines.iter().position(|line| line == method).expect(method);
        lines[at + 1].clone()
    };
    let append = appended(&text_with_guide(ToolRole::Plain));
    assert_eq!(after("session/new"), append);
    assert_eq!(after("session/load"), append);
    // The text is in the system prompt, so the first prompt is the user's alone.
    let blocks = prompt_blocks(&log);
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].len(), 1);
    assert_eq!(blocks[0][0]["text"], "hi");
    remove_google_files(&log);
}

#[test]
fn gemini_reads_the_file_and_is_sent_nothing_else() {
    let log = method_log();
    let mut fake = google("gemini-asks", &log, vec![]);
    let (session, _) = create_on_gemini(&mut fake);
    prompt_and_wait(&mut fake, &session);
    let folder = open_folder(&instructions_beside(&log), &session);
    assert_eq!(
        std::fs::read_to_string(folder.join("partitur.instructions.md"))
            .expect("the session's text is written"),
        text_with_guide(ToolRole::Plain)
    );
    let blocks = prompt_blocks(&log);
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].len(), 1);
    assert_eq!(blocks[0][0]["text"], "hi");
    assert!(!system_prompt_logged(&log));
    remove_google_files(&log);
}

#[test]
fn an_unknown_v1_agent_gets_the_text_ahead_of_its_first_prompt() {
    // Its folder is written, but nothing says that an agent of this name reads it.
    let log = method_log();
    let other = vec![(AGENT_NAME_VAR.to_owned(), "Other".to_owned())];
    let mut fake = google("gemini-asks", &log, other);
    let (session, _) = create_on_gemini(&mut fake);
    prompt_and_wait(&mut fake, &session);
    prompt_and_wait(&mut fake, &session);
    let blocks = prompt_blocks(&log);
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0].len(), 2);
    assert_eq!(blocks[0][0]["text"], text_with_guide(ToolRole::Plain));
    assert_eq!(blocks[0][1]["text"], "hi");
    assert_eq!(blocks[1].len(), 1);
    assert!(!system_prompt_logged(&log));
    remove_google_files(&log);
}

#[test]
fn a_resumed_antigravity_session_gets_no_instructions() {
    let log = method_log();
    let mut fake = google_with_args(&AGY_ARGS, &log, vec![]);
    let session = SessionId::new();
    fake.backend
        .load_session(
            RequestId(2),
            session.clone(),
            &claude(),
            &BackendSessionId::new("gm-1"),
            &at(cwd()),
            SessionSetup::for_role(ToolRole::Plain),
        )
        .expect("the load is queued");
    let loaded = fake.next();
    assert!(
        matches!(&loaded, BackendEvent::SessionLoaded { session: s, .. } if *s == session),
        "unexpected event: {loaded:?}"
    );
    prompt_and_wait(&mut fake, &session);
    let blocks = prompt_blocks(&log);
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].len(), 1);
    assert_eq!(blocks[0][0]["text"], "hi");
    remove_google_files(&log);
}

#[test]
fn an_antigravity_orchestrator_restarts_in_plan_mode() {
    let log = method_log();
    let mut fake = google_with_args(&AGY_ARGS, &log, vec![]);
    create_on_google_as(&mut fake, ToolRole::Orchestrator);
    let lines = methods(&log);
    assert_eq!(lines.iter().filter(|line| *line == "initialize").count(), 2);
    let starts = started_with(&log);
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[0], ["acp", "--process-per-session"]);
    assert_eq!(
        starts[1],
        ["acp", "--process-per-session", "--mode", "plan"]
    );
    // Only the restarted agent opened the session.
    assert_eq!(
        lines.iter().filter(|line| *line == "session/new").count(),
        1
    );
    remove_google_files(&log);
}

#[test]
fn antigravity_without_process_per_session_is_noted() {
    let log = method_log();
    let mut fake = google_with_args(&["antigravity-asks", "acp"], &log, vec![]);
    let (session, _) = create_on_google_as(&mut fake, ToolRole::Plain);
    assert_eq!(
        fake.next(),
        update(&session, AgentUpdate::Notice(NO_ASKING_NOTICE.to_owned()))
    );
    assert_eq!(
        fake.next(),
        update(
            &session,
            AgentUpdate::Notice(
                "Antigravity was started without --process-per-session, so Partitur's tools may \
                 not reach it. Add it to the backend's args."
                    .to_owned()
            )
        )
    );
    remove_google_files(&log);
}

#[test]
fn antigravity_without_modes_shows_the_asking_notice() {
    let log = method_log();
    let mut fake = google_with_args(&AGY_ARGS, &log, vec![]);
    let (session, _) = create_on_google_as(&mut fake, ToolRole::Plain);
    assert_eq!(
        fake.next(),
        update(&session, AgentUpdate::Notice(NO_ASKING_NOTICE.to_owned()))
    );
    // With the argument given, nothing else is noted: the turn is next.
    fake.prompt(&session);
    assert_eq!(fake.next(), update(&session, AgentUpdate::TurnStarted));
    remove_google_files(&log);
}

#[test]
fn an_uninstructed_gemini_orchestrator_restarts_in_plan_mode() {
    let log = method_log();
    let (dir, blocker) = unwritable_dir();
    let mut fake = google_instructed_in(&["gemini-asks", "--acp"], &log, vec![], dir);
    let (session, _) = create_on_google_as(&mut fake, ToolRole::Orchestrator);
    assert_eq!(
        fake.next(),
        update(
            &session,
            AgentUpdate::Notice(UNINSTRUCTED_NOTICE.to_owned())
        )
    );
    let lines = methods(&log);
    assert_eq!(lines.iter().filter(|line| *line == "initialize").count(), 2);
    assert_eq!(
        started_with(&log),
        [vec!["--acp"], vec!["--acp", "--approval-mode", "plan"]]
    );
    // Only the restarted agent opened the session.
    assert_eq!(
        lines.iter().filter(|line| *line == "session/new").count(),
        1
    );
    // Without the folder Gemini CLI reads, the session's text goes ahead of its first prompt.
    prompt_and_wait(&mut fake, &session);
    let blocks = prompt_blocks(&log);
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].len(), 2);
    assert_eq!(
        blocks[0][0]["text"],
        text_with_guide(ToolRole::Orchestrator)
    );
    assert_eq!(blocks[0][1]["text"], "hi");
    remove_google_files(&log);
    std::fs::remove_file(blocker).expect("the blocker is removed");
}

#[test]
fn an_instructed_gemini_orchestrator_starts_once() {
    let log = method_log();
    let mut fake = google_with_args(&["gemini-asks", "--acp"], &log, vec![]);
    create_on_google_as(&mut fake, ToolRole::Orchestrator);
    let lines = methods(&log);
    assert_eq!(lines.iter().filter(|line| *line == "initialize").count(), 1);
    assert_eq!(started_with(&log), [vec!["--acp"]]);
    remove_google_files(&log);
}

#[test]
fn antigravitys_call_of_partiturs_tool_is_named_as_partiturs() {
    let log = method_log();
    let mut fake = google_with_args(&AGY_ARGS, &log, vec![]);
    let (session, _) = create_on_google_as(&mut fake, ToolRole::Plain);
    fake.prompt(&session);
    let ended = update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn));
    let mut calls = Vec::new();
    loop {
        let event = fake.next();
        if event == ended {
            break;
        }
        if let BackendEvent::Update {
            update: AgentUpdate::ToolCall { title, .. },
            ..
        } = event
        {
            calls.push(title);
        }
    }
    assert_eq!(calls, ["mcp__partitur__show_svg"]);
    remove_google_files(&log);
}

/// Every line Partitur's backend logged in this test binary since [`capture_the_log`], each as
/// its fields, `name=value`, one after the other.
static LOGGED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Keeps what the backend logs, at every level, in [`LOGGED`].
struct Capture;

/// The fields of one logged line.
struct Line(String);

impl tracing::field::Visit for Line {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        use std::fmt::Write as _;
        let _ = write!(self.0, "{}={value:?} ", field.name());
    }
}

impl tracing::Subscriber for Capture {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        metadata.target().starts_with("partitur_backend_acp")
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let mut line = Line(String::new());
        event.record(&mut line);
        LOGGED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(line.0);
    }

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

/// Starts keeping what the backend logs, on every thread and for the rest of this test binary.
fn capture_the_log() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        tracing::subscriber::set_global_default(Capture).expect("no other test set a subscriber");
    });
}

/// The lines logged so far that name `session`.
fn logged_about(session: &SessionId) -> Vec<String> {
    let session = session.to_string();
    LOGGED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .filter(|line| line.contains(&session))
        .cloned()
        .collect()
}

#[test]
fn the_log_names_a_sessions_tools_without_its_token() {
    capture_the_log();
    let mut fake = Fake::start("reports-tools");
    let session = fake.create_as(ToolRole::Plain);
    let token = fake.endpoints.endpoint(&session, ToolRole::Plain).token;

    // The agent is given its tools with the token, and says both in its message.
    let _ = tools_of(&mut fake, &session);

    let lines = logged_about(&session);
    let opening = lines
        .iter()
        .find(|line| line.contains("session/new"))
        .unwrap_or_else(|| panic!("the request that opens the session was logged: {lines:#?}"));
    assert!(opening.contains("Bearer <token>"), "{opening}");
    let said = lines
        .iter()
        .filter(|line| line.contains("agent_message_chunk"))
        .count();
    assert!(said > 0, "the agent's message was logged: {lines:#?}");
    for line in &lines {
        assert!(
            !line.contains(&token),
            "a logged line holds the token: {line}"
        );
    }
}

#[test]
fn closing_a_session_makes_the_tool_server_forget_its_token() {
    let mut fake = Fake::start("reports-tools");
    let session = fake.create_as(ToolRole::Plain);
    let before = fake.endpoints.endpoint(&session, ToolRole::Plain);
    let _ = tools_of(&mut fake, &session);

    fake.backend
        .close_session(session.clone())
        .expect("the close is queued");

    let after = fake.endpoints.endpoint(&session, ToolRole::Plain);
    assert_eq!(after.url, before.url);
    assert_ne!(after.token, before.token);
}
