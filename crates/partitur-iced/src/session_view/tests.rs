#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use partitur_core::testing::on_disk;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::test_support::simulator;
use futures::StreamExt;
use iced::advanced::renderer::Headless;
use iced::advanced::widget::Operation;
use iced::advanced::widget::operation::Scrollable;
use iced::keyboard::{self, Key, Modifiers, key};
use iced::widget::{Id, text_editor};
use iced::{Point, Rectangle, Size, Vector, mouse};
use iced_test::runtime;
use iced_test::runtime::user_interface::{self, UserInterface};
use partitur_core::testing::{Call, MemoryGit, MemoryStore, RecordingBackend, single_claude};
use partitur_core::{
    AgentUpdate, App, BackendEvent, BackendId, BackendInfo, BackendSessionId, CheckOutcome,
    CheckReason, ChildOutcome, ChildState, ChildWait, CommandVerdict, ConfigCategory, ConfigChoice,
    ConfigId, ConfigOption, ConfigValueId, Decision, Entry, Folder, GateDecision, GlobalSettings,
    OrchestratorTool, PermissionAnswer, PermissionId, PermissionKind, PermissionOption,
    PermissionOptionId, PlannedTask, Prepared, PromptContent, ProposalId, ProposedChild,
    RESUME_PROMPT, RepositoryId, Scope, SentAttachment, SessionId, Status, StopReason,
    SuperpowersV7Event, TitleProposal, ToolCallId, ToolContent, ToolKind, ToolStatus,
    TranscriptRecord, TurnOrigin,
};
use tempfile::TempDir;

use super::children::{
    CARD_GAP, CHILDREN_SUMMARY, HIDE_FINISHED, card_title_budget, show_finished,
};
use super::entries::EXCERPT_BUDGET;
use super::*;
use crate::app::{Message, State, Tab, update, view};
use crate::jump::JumpMessage;
use crate::paste::{Image, Pasted};
use crate::prose::{COPIED, COPY};
use crate::status_pills::{CHILD_ASKS_YOU, shown_status};
use crate::test_support::{
    backend_id, composer_of, deliver, deliver_tool, feed, orchestrated, session_on_host,
    settle_files, shown, shown_composer, state_after_interrupted_turn, state_on_removed_backend,
    temp_dir, two_backends,
};

/// A state whose current session was created by the backend with a model and an effort
/// option, plus the backend that recorded the calls and the session's id.
struct Fixture {
    state: State,
    backend: RecordingBackend,
    store: MemoryStore,
    files: partitur_core::testing::MemoryFiles,
    session: SessionId,
    _dir: TempDir,
}

impl Fixture {
    /// Lets the files fake answer every read the application asked for.
    fn answer_files(&mut self) {
        settle_files(&mut self.state, &self.files);
    }
}

fn choice(id: &str, name: &str) -> ConfigChoice {
    ConfigChoice {
        id: ConfigValueId::new(id),
        name: name.into(),
    }
}

fn config() -> Vec<ConfigOption> {
    vec![
        ConfigOption {
            id: ConfigId::new("model"),
            name: "Model".into(),
            category: ConfigCategory::Model,
            current: ConfigValueId::new("sonnet"),
            choices: vec![choice("sonnet", "Sonnet"), choice("opus", "Opus")],
        },
        ConfigOption {
            id: ConfigId::new("effort"),
            name: "Effort".into(),
            category: ConfigCategory::Effort,
            current: ConfigValueId::new("medium"),
            choices: vec![choice("low", "Low"), choice("medium", "Medium")],
        },
    ]
}

fn fixture(updates: impl IntoIterator<Item = TranscriptRecord>) -> Fixture {
    let (backends, default) = single_claude();
    fixture_on(backends, default, updates)
}

/// Like [`fixture`], with `backends` configured and `default` running the session.
fn fixture_on(
    backends: Vec<BackendInfo>,
    default: BackendId,
    updates: impl IntoIterator<Item = TranscriptRecord>,
) -> Fixture {
    fixture_in(temp_dir(), backends, default, updates)
}

/// Like [`fixture_on`], with the project opened from `dir`.
fn fixture_in(
    dir: TempDir,
    backends: Vec<BackendInfo>,
    default: BackendId,
    updates: impl IntoIterator<Item = TranscriptRecord>,
) -> Fixture {
    let backend = RecordingBackend::new();
    let store = MemoryStore::new();
    let files = partitur_core::testing::MemoryFiles::on_disk().with_settings_from(store.clone());
    let app = App::load(
        Box::new(backend.clone()),
        Box::new(store.clone()),
        Box::new(store.clone()),
        Box::new(MemoryGit::new()),
        Box::new(files.clone()),
        backends,
        default,
        GlobalSettings::default(),
        Box::new(partitur_core::testing::FixedClock::default()),
    )
    .unwrap();
    let mut state = crate::test_support::booted(app);
    let project = partitur_core::testing::open_project(&mut state.app, &files, dir.path()).unwrap();
    let session = state.app.new_session(project, Scope::Project).unwrap();
    let (request, ..) = backend
        .calls()
        .first()
        .and_then(Call::as_new_session)
        .map(|(request, session, cwd)| (request, session.clone(), cwd.clone()))
        .unwrap();
    let created = BackendEvent::SessionCreated {
        request,
        session: session.clone(),
        backend_session: BackendSessionId::new("b-1"),
        config: config(),
    };
    apply(&mut state, [Message::Backend(created)]);
    for record in updates {
        feed(&mut state, &session, record);
    }
    state.tab = Tab::Session;
    assert_eq!(state.error, None);
    Fixture {
        state,
        backend,
        store,
        files,
        session,
        _dir: dir,
    }
}

/// A user prompt, an answer, a thought, a tool call and a permission request.
fn conversation() -> Vec<TranscriptRecord> {
    vec![
        TranscriptRecord::UserText("Explain the build".into()),
        TranscriptRecord::AgentText("Hello **world**".into()),
        TranscriptRecord::AgentThought("the workspace has two crates".into()),
        TranscriptRecord::ToolCall {
            id: ToolCallId::new("t-1"),
            title: "Read Cargo.toml".into(),
            kind: ToolKind::Read,
            status: ToolStatus::Completed,
            content: vec![ToolContent::Text("[workspace]".into())],
            locations: vec![PathBuf::from("Cargo.toml")],
            raw_input: None,
            call_result: None,
            widget: None,
        },
        TranscriptRecord::PermissionRequested {
            id: PermissionId(1),
            tool_call_id: ToolCallId::new("t-2"),
            title: "Run cargo test".into(),
            kind: ToolKind::Execute,
            options: vec![
                PermissionOption {
                    id: PermissionOptionId::new("allow"),
                    name: "Allow once".into(),
                    kind: PermissionKind::AllowOnce,
                },
                PermissionOption {
                    id: PermissionOptionId::new("reject"),
                    name: "Reject".into(),
                    kind: PermissionKind::RejectOnce,
                },
            ],
            name: None,
            locations: Vec::new(),
            partitur_tool: false,
            command: None,
        },
    ]
}

/// A thought longer than a row shows, and how the row begins it.
const LONG_THOUGHT: &str = "The workspace has two crates, and the build script of the \
                            second one generates the bindings the first one links against, \
                            so the order of the build matters.";
const LONG_THOUGHT_BEGINNING: &str =
    "The workspace has two crates, and the build script of the second one generates the binding…";

/// A finished call of `kind` titled `title` that touches `file`.
fn tool_call(id: &str, kind: ToolKind, title: &str, file: PathBuf) -> TranscriptRecord {
    TranscriptRecord::ToolCall {
        id: ToolCallId::new(id),
        title: title.into(),
        kind,
        status: ToolStatus::Completed,
        content: vec![ToolContent::Text(format!("output of {id}"))],
        locations: vec![file],
        raw_input: None,
        call_result: None,
        widget: None,
    }
}

/// Feeds every message through `update`, dropping the tasks: the simulator cannot run them.
fn apply(state: &mut State, messages: impl IntoIterator<Item = Message>) {
    for message in messages {
        let _task = update(state, message);
    }
}

fn names(choices: &[BackendChoice]) -> Vec<&str> {
    choices.iter().map(|choice| choice.name.as_str()).collect()
}

fn session(message: SessionMessage) -> Message {
    Message::Session(message)
}

/// A key press with `modifiers` held, as the windowing system reports it.
fn press(key: Key, text: Option<&str>, modifiers: Modifiers) -> iced::Event {
    iced::Event::Keyboard(keyboard::Event::KeyPressed {
        key: key.clone(),
        modified_key: key,
        physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
        location: keyboard::Location::Standard,
        modifiers,
        text: text.map(Into::into),
        repeat: false,
    })
}

#[test]
fn a_session_renders_user_agent_thought_tool_and_permission_entries() {
    let fixture = fixture(conversation());
    let mut ui = simulator(view(&fixture.state));

    ui.find("Explain the build").unwrap();
    ui.find("thinking").unwrap();
    ui.find("the workspace has two crates").unwrap();
    ui.find("tools").unwrap();
    ui.find("Reading").unwrap();
    ui.find("Cargo.toml").unwrap();
    // The call's own line, with its kind and title, shows once the row is expanded.
    assert!(ui.find("Read Cargo.toml").is_err());
    assert!(ui.find("read").is_err());
    ui.find("Run cargo test").unwrap();
    ui.find("Allow once").unwrap();
    ui.find("Reject").unwrap();
    ui.find("asks you").unwrap();
    // The answer is rendered as Markdown from the cache, not as its raw text.
    assert!(ui.find("Hello **world**").is_err());
    let items = fixture
        .state
        .session
        .markdown
        .items(&fixture.session, 1)
        .unwrap();
    assert_eq!(items.len(), 1);
}

#[test]
fn an_answers_headings_paragraphs_and_code_are_selectable_text() {
    let fixture = fixture([TranscriptRecord::AgentText(
        "# Plan\n\nFirst the **API**.\n\n## Then\n\n### Three\n\n#### Four\n\n##### Five\n\n\
         ###### Six\n\n```rust\nlet x = 1;\n```\n"
            .into(),
    )]);
    let mut ui = simulator(view(&fixture.state));

    // Selectable text says what it holds, so each block is found by its words.
    ui.find("Plan").unwrap();
    ui.find("First the API.").unwrap();
    for heading in ["Then", "Three", "Four", "Five", "Six"] {
        ui.find(heading).unwrap();
    }
    ui.find("let x = 1;").unwrap();
}

/// The first text `label` whose centre lies within `area`.
fn text_within(
    ui: &mut iced_test::Simulator<'_, Message>,
    label: &'static str,
    area: Rectangle,
) -> Option<Rectangle> {
    ui.find(
        move |candidate: iced_test::selector::Candidate<'_>| match candidate {
            iced_test::selector::Candidate::Text {
                content, bounds, ..
            } if content == label && area.contains(bounds.center()) => Some(bounds),
            _ => None,
        },
    )
    .ok()
}

#[test]
fn copying_a_code_block_takes_its_code_without_the_trailing_newline() {
    assert_eq!(crate::prose::copied_code("fn main() {}\n"), "fn main() {}");
    assert_eq!(crate::prose::copied_code("x"), "x");
    assert_eq!(crate::prose::copied_code("a\n\n"), "a\n");
}

#[test]
fn an_answer_offers_to_copy_it_and_a_click_copies_its_markdown() {
    let fixture = fixture([TranscriptRecord::AgentText("Use **this**.".into())]);
    let mut ui = simulator(view(&fixture.state));
    let answer = ui.find("Use this.").unwrap().bounds();

    ui.point_at(answer.center());
    ui.click(COPY).unwrap();

    assert!(
        ui.into_messages()
            .any(|message| message == session(SessionMessage::Copy("Use **this**.".into())))
    );
}

#[test]
fn a_code_block_offers_to_copy_its_code() {
    let fixture = fixture([TranscriptRecord::AgentText(
        "Run:\n\n```sh\ncargo test\n```\n\nThen push.".into(),
    )]);
    let mut ui = simulator(view(&fixture.state));
    let code = ui.find("cargo test").unwrap().bounds();
    let answer_end = ui.find("Then push.").unwrap().bounds();
    // The block's button sits at its top right, the answer's at the answer's bottom right.
    let block_row = Rectangle {
        x: 0.0,
        y: code.y - 40.0,
        width: 4000.0,
        height: answer_end.y - code.y + 40.0,
    };
    let button = text_within(&mut ui, COPY, block_row).unwrap();

    ui.point_at(button.center());
    let _ = ui.simulate(iced_test::simulator::click());

    assert_eq!(
        ui.into_messages().collect::<Vec<_>>(),
        [session(SessionMessage::Copy("cargo test".into()))]
    );
}

#[test]
fn a_copied_answer_reads_copied_on_its_button() {
    let mut fixture = fixture([TranscriptRecord::AgentText("Use **this**.".into())]);
    fixture.state.session.copied = Some(("Use **this**.".into(), Instant::now()));

    let mut ui = simulator(view(&fixture.state));

    ui.find(COPIED).unwrap();
    assert!(ui.find(COPY).is_err());
}

#[test]
fn a_copy_writes_the_clipboard_and_reads_copied_until_it_fades() {
    let mut fixture = fixture(Vec::new());
    let task = super::update(&mut fixture.state, SessionMessage::Copy("x".into()));
    assert!(task.units() > 0);
    assert_eq!(
        fixture
            .state
            .session
            .copied
            .as_ref()
            .map(|(text, _)| text.as_str()),
        Some("x")
    );

    let _ = super::update(&mut fixture.state, SessionMessage::CopyFade);
    assert!(fixture.state.session.copied.is_some(), "not yet faded");

    fixture.state.session.copied.as_mut().unwrap().1 =
        Instant::now().checked_sub(Duration::from_secs(2)).unwrap();
    let _ = super::update(&mut fixture.state, SessionMessage::CopyFade);
    assert!(fixture.state.session.copied.is_none());
}

#[test]
fn the_fade_tick_runs_only_while_something_is_copied() {
    let mut fixture = fixture(Vec::new());
    let idle = crate::app::subscription(&fixture.state);
    fixture.state.session.copied = Some(("x".into(), Instant::now()));
    let copying = crate::app::subscription(&fixture.state);

    assert_eq!(
        iced::advanced::subscription::into_recipes(copying).len(),
        iced::advanced::subscription::into_recipes(idle).len() + 1
    );
}

#[test]
fn user_prompts_and_tool_calls_offer_no_copy() {
    let mut fixture = fixture([
        TranscriptRecord::UserText("Explain the build".into()),
        tool_call(
            "t-1",
            ToolKind::Read,
            "Read Cargo.toml",
            PathBuf::from("Cargo.toml"),
        ),
    ]);
    apply(
        &mut fixture.state,
        [session(SessionMessage::ToggleTools(1))],
    );
    let mut ui = simulator(view(&fixture.state));
    let prompt = ui.find("Explain the build").unwrap().bounds();

    ui.point_at(prompt.center());

    assert!(ui.find(COPY).is_err());
}

#[test]
fn a_calls_diff_patch_and_terminal_output_are_selectable_text() {
    let mut fixture = fixture([TranscriptRecord::ToolCall {
        id: ToolCallId::new("t-1"),
        title: "Edit main.rs".into(),
        kind: ToolKind::Edit,
        status: ToolStatus::Completed,
        content: vec![
            ToolContent::Diff {
                path: PathBuf::from("src/main.rs"),
                old: Some("fn old() {}".into()),
                new: "fn new() {}".into(),
            },
            ToolContent::Patch {
                paths: vec![PathBuf::from("src/lib.rs")],
                text: "+added line\n-removed line".into(),
            },
            ToolContent::Terminal("tests passed".into()),
        ],
        locations: Vec::new(),
        raw_input: None,
        call_result: None,
        widget: None,
    }]);
    apply(
        &mut fixture.state,
        [
            session(SessionMessage::ToggleTools(0)),
            session(SessionMessage::ToggleEntry(0)),
        ],
    );
    let mut ui = simulator(view(&fixture.state));

    for words in [
        "src/main.rs",
        "fn old() {}",
        "fn new() {}",
        "src/lib.rs",
        "+added line",
        "-removed line",
        "tests passed",
    ] {
        ui.find(words).unwrap();
    }
}

#[test]
fn orchestration_entries_render_their_labels() {
    let api = RepositoryId::try_from("api").unwrap();
    let web = RepositoryId::try_from("web").unwrap();
    let proposal = ProposalId::new();
    // Two repositories make the project session an orchestrator, whose proposal is a split.
    let dir = temp_dir();
    for name in ["api", "web"] {
        std::fs::create_dir_all(dir.path().join(name).join(".git")).unwrap();
    }
    let (backends, default) = single_claude();
    let fixture = fixture_in(
        dir,
        backends,
        default,
        [
            TranscriptRecord::OrchestratorPrompt("Add the endpoint".into()),
            TranscriptRecord::PartiturPrompt("children started:".into()),
            TranscriptRecord::ChildResult {
                child: SessionId::new(),
                repository: api.clone(),
                title: "API endpoint".into(),
                origin: TurnOrigin::User,
                outcome: ChildOutcome::Failed("boom".into()),
                text: "half done".into(),
                state: ChildState::default(),
            },
            TranscriptRecord::ChildrenProposed {
                id: proposal.clone(),
                children: vec![
                    ProposedChild {
                        suggested: partitur_core::Suggested::default(),
                        repository: api.clone(),
                        prompt: "Add the endpoint".into(),
                        title: "Endpoint".into(),
                        title_source: partitur_core::TitleSource::Given,
                        base: None,
                    },
                    ProposedChild {
                        suggested: partitur_core::Suggested::default(),
                        repository: web,
                        prompt: "Show the endpoint's data".into(),
                        title: "Page".into(),
                        title_source: partitur_core::TitleSource::Given,
                        base: None,
                    },
                ],
            },
            TranscriptRecord::ProposalDecided {
                id: proposal,
                decision: Decision::Rejected {
                    note: Some("not now".into()),
                },
            },
            TranscriptRecord::TitleProposed(TitleProposal {
                child: SessionId::new(),
                repository: api.clone(),
                title: "API endpoint".into(),
                proposed: "Auth flow".into(),
                by_user: false,
            }),
        ],
    );
    let mut ui = simulator(view(&fixture.state));

    ui.find("from orchestrator").unwrap();
    // The toolbar's wordmark and the line over Partitur's prompt.
    assert_eq!(shown(&mut ui, "Partitur"), 2);
    ui.find("api failed: boom").unwrap();
    ui.find("turn started by the user").unwrap();
    ui.find("half done").unwrap();
    // A decided proposal says what the user decided, not what was proposed.
    ui.find("You rejected the split.").unwrap();
    ui.find("not now").unwrap();
    assert!(ui.find("Proposed split").is_err());
    assert!(ui.find("Show the endpoint's data").is_err());
    ui.find("api proposes the title \"Auth flow\"").unwrap();
}

#[test]
fn a_waiting_child_result_names_its_gate_or_its_question() {
    let api = RepositoryId::try_from("api").unwrap();
    let result = |text: &str, waits| TranscriptRecord::ChildResult {
        child: SessionId::new(),
        repository: api.clone(),
        title: "API endpoint".into(),
        origin: TurnOrigin::Orchestrator,
        outcome: ChildOutcome::Ended(StopReason::EndTurn),
        text: text.into(),
        state: ChildState {
            step: Some("execute · checkpoint".into()),
            waits,
        },
    };
    let fixture = fixture([
        result(
            "Task 4 is done",
            Some(ChildWait::Gate {
                word: "checkpoint".into(),
            }),
        ),
        result(
            "Which one?",
            Some(ChildWait::Question(partitur_core::Question {
                text: "Merge or PR?".into(),
                options: Vec::new(),
            })),
        ),
        result("All green", None),
    ]);
    let mut ui = simulator(view(&fixture.state));

    ui.find("waits at its checkpoint:").unwrap();
    ui.find("Task 4 is done").unwrap();
    ui.find("asks:").unwrap();
    ui.find("Which one?").unwrap();
    assert_eq!(shown(&mut ui, "reported back:"), 1);
    ui.find("All green").unwrap();
}

#[test]
fn a_prompt_names_who_sent_it() {
    let fixture = fixture([TranscriptRecord::UserText("Explain the build".into())]);
    let mut ui = simulator(view(&fixture.state));
    assert_eq!(shown(&mut ui, "you"), 1);
    assert_eq!(shown(&mut ui, "from orchestrator"), 0);
    // Only the toolbar's wordmark.
    assert_eq!(shown(&mut ui, "Partitur"), 1);
    drop(ui);

    let fixture = self::fixture([
        TranscriptRecord::OrchestratorPrompt("Add the endpoint".into()),
        TranscriptRecord::PartiturPrompt("children started:".into()),
    ]);
    let mut ui = simulator(view(&fixture.state));
    assert_eq!(shown(&mut ui, "you"), 0);
    assert_eq!(shown(&mut ui, "from orchestrator"), 1);
    assert_eq!(shown(&mut ui, "Partitur"), 2);
    ui.find("Add the endpoint").unwrap();
    ui.find("children started:").unwrap();
}

#[test]
fn a_long_thought_is_cut_and_expands_to_the_whole() {
    let mut fixture = fixture([TranscriptRecord::AgentThought(LONG_THOUGHT.into())]);
    let mut ui = simulator(view(&fixture.state));

    ui.find(LONG_THOUGHT_BEGINNING).unwrap();
    assert!(ui.find(LONG_THOUGHT).is_err());
    assert!(ui.find("collapse").is_err());
    ui.click("expand").unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    assert_eq!(messages, [session(SessionMessage::ToggleEntry(0))]);

    apply(&mut fixture.state, messages);
    let mut ui = simulator(view(&fixture.state));
    ui.find(LONG_THOUGHT).unwrap();
    assert!(ui.find(LONG_THOUGHT_BEGINNING).is_err());
    assert!(ui.find("expand").is_err());
    ui.click("collapse").unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    assert_eq!(messages, [session(SessionMessage::ToggleEntry(0))]);

    apply(&mut fixture.state, messages);
    let mut ui = simulator(view(&fixture.state));
    ui.find(LONG_THOUGHT_BEGINNING).unwrap();
}

#[test]
fn a_short_thought_is_shown_whole_without_a_control() {
    let fixture = fixture([TranscriptRecord::AgentThought(
        "the workspace has two crates".into(),
    )]);
    let mut ui = simulator(view(&fixture.state));

    ui.find("thinking").unwrap();
    ui.find("the workspace has two crates").unwrap();
    assert!(ui.find("expand").is_err());
    assert!(ui.find("collapse").is_err());
}

/// A permission request titled `title` with one option, settled by choosing it when
/// `settled` is set.
fn permission_updates(title: &str, settled: bool) -> Vec<TranscriptRecord> {
    let mut updates = vec![TranscriptRecord::PermissionRequested {
        id: PermissionId(1),
        tool_call_id: ToolCallId::new("t-2"),
        title: title.into(),
        kind: ToolKind::Execute,
        options: vec![PermissionOption {
            id: PermissionOptionId::new("allow"),
            name: "Allow once".into(),
            kind: PermissionKind::AllowOnce,
        }],
        name: None,
        locations: Vec::new(),
        partitur_tool: false,
        command: None,
    }];
    if settled {
        updates.push(TranscriptRecord::PermissionAnswered {
            id: PermissionId(1),
            option: Some(PermissionOptionId::new("allow")),
        });
    }
    updates
}

#[test]
fn a_settled_permissions_long_title_is_cut_and_expands_to_the_whole() {
    let full = "x".repeat(EXCERPT_BUDGET + 40);
    let mut fixture = fixture(permission_updates(&full, true));
    let mut ui = simulator(view(&fixture.state));

    assert_eq!(shown(&mut ui, &full), 0);
    assert!(ui.find("collapse").is_err());
    ui.click("expand").unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    assert_eq!(messages, [session(SessionMessage::ToggleEntry(0))]);

    apply(&mut fixture.state, messages);
    let mut ui = simulator(view(&fixture.state));
    assert_eq!(shown(&mut ui, &full), 1);
    assert!(ui.find("expand").is_err());
    ui.find("collapse").unwrap();
}

#[test]
fn an_open_permission_shows_its_whole_title() {
    let full = "x".repeat(EXCERPT_BUDGET + 40);
    let fixture = fixture(permission_updates(&full, false));
    let mut ui = simulator(view(&fixture.state));

    assert_eq!(shown(&mut ui, &full), 1);
    assert!(ui.find("expand").is_err());
}

#[test]
fn a_settled_permissions_short_title_has_no_control() {
    let fixture = fixture(permission_updates("ls", true));
    let mut ui = simulator(view(&fixture.state));

    ui.find("ls").unwrap();
    assert!(ui.find("expand").is_err());
    assert!(ui.find("collapse").is_err());
}

#[test]
fn consecutive_tool_calls_share_one_row_and_separate_runs_get_their_own() {
    let call = |id: &str| tool_call(id, ToolKind::Read, id, PathBuf::from(format!("{id}.rs")));
    let fixture = fixture([
        call("one"),
        call("two"),
        TranscriptRecord::AgentText("Now the third".into()),
        call("three"),
    ]);
    let mut ui = simulator(view(&fixture.state));

    assert_eq!(shown(&mut ui, "tools"), 2);
    assert_eq!(shown(&mut ui, "Reading"), 3);
    for file in ["one.rs", "two.rs", "three.rs"] {
        ui.find(file).unwrap();
    }
}

#[test]
fn the_tools_row_names_each_call_by_its_verb_and_relative_path() {
    let dir = temp_dir();
    let (backends, default) = single_claude();
    let inside = dir.path().join("src").join("main.rs");
    let updates = [
        tool_call("t-1", ToolKind::Edit, "Edit main.rs", inside),
        tool_call(
            "t-2",
            ToolKind::Read,
            "Read hosts",
            PathBuf::from("/etc/hosts"),
        ),
    ];
    let fixture = fixture_in(dir, backends, default, updates);
    let mut ui = simulator(view(&fixture.state));

    assert_eq!(shown(&mut ui, "tools"), 1);
    ui.find("Writing").unwrap();
    let written = Path::new("src").join("main.rs");
    ui.find(written.display().to_string().as_str()).unwrap();
    // A file outside the session's folder keeps its whole path.
    ui.find("Reading").unwrap();
    ui.find("/etc/hosts").unwrap();
    assert!(ui.find("+1 more").is_err());
}

#[test]
fn a_call_without_a_file_or_a_verb_is_named_by_its_title() {
    let fixture = fixture([
        TranscriptRecord::ToolCall {
            id: ToolCallId::new("t-1"),
            title: "cargo test".into(),
            kind: ToolKind::Execute,
            status: ToolStatus::InProgress,
            content: Vec::new(),
            locations: Vec::new(),
            raw_input: None,
            call_result: None,
            widget: None,
        },
        tool_call(
            "t-2",
            ToolKind::Other,
            "Plan the release",
            PathBuf::from("notes.md"),
        ),
    ]);
    let mut ui = simulator(view(&fixture.state));

    ui.find("Running").unwrap();
    ui.find("cargo test").unwrap();
    ui.find("Plan the release").unwrap();
    assert!(ui.find("notes.md").is_err());
}

#[test]
fn calls_beyond_the_rows_budget_are_counted() {
    let call = |id: &str| {
        let file = PathBuf::from(format!("src/{id}_handler.rs"));
        tool_call(id, ToolKind::Read, id, file)
    };
    let fixture = fixture(["first", "second", "third", "fourth"].map(call));
    let mut ui = simulator(view(&fixture.state));

    ui.find("src/first_handler.rs").unwrap();
    ui.find("src/second_handler.rs").unwrap();
    assert!(ui.find("src/third_handler.rs").is_err());
    assert!(ui.find("src/fourth_handler.rs").is_err());
    ui.find("+2 more").unwrap();
}

#[test]
fn an_expanded_tools_row_lists_its_calls_and_a_call_expands_to_its_content() {
    let mut fixture = fixture([
        TranscriptRecord::UserText("Explain the build".into()),
        tool_call(
            "t-1",
            ToolKind::Read,
            "Read Cargo.toml",
            PathBuf::from("Cargo.toml"),
        ),
        tool_call(
            "t-2",
            ToolKind::Search,
            "Search for build.rs",
            PathBuf::from("crates"),
        ),
    ]);
    let mut ui = simulator(view(&fixture.state));
    assert!(ui.find("Read Cargo.toml").is_err());
    ui.click("expand").unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    assert_eq!(messages, [session(SessionMessage::ToggleTools(1))]);

    apply(&mut fixture.state, messages);
    let mut ui = simulator(view(&fixture.state));
    ui.find("2 calls").unwrap();
    ui.find("read").unwrap();
    ui.find("search").unwrap();
    assert_eq!(shown(&mut ui, "done"), 2);
    assert!(ui.find("expand").is_err());
    // The summary gave way to the list.
    assert!(ui.find("Reading").is_err());
    assert!(ui.find("output of t-2").is_err());
    ui.find("Read Cargo.toml").unwrap();
    ui.click("Search for build.rs").unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    assert_eq!(messages, [session(SessionMessage::ToggleEntry(2))]);

    apply(&mut fixture.state, messages);
    let mut ui = simulator(view(&fixture.state));
    ui.find("output of t-2").unwrap();
    ui.find("crates").unwrap();
    assert!(ui.find("output of t-1").is_err());
    ui.click("collapse").unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    assert_eq!(messages, [session(SessionMessage::ToggleTools(1))]);

    apply(&mut fixture.state, messages);
    let mut ui = simulator(view(&fixture.state));
    ui.find("Reading").unwrap();
    assert!(ui.find("Search for build.rs").is_err());
}

#[test]
fn an_expanded_entry_stays_with_its_session() {
    let mut fixture = fixture([
        TranscriptRecord::UserText("Explain the build".into()),
        TranscriptRecord::AgentText("Hello".into()),
        TranscriptRecord::AgentThought(LONG_THOUGHT.into()),
    ]);
    apply(
        &mut fixture.state,
        [session(SessionMessage::ToggleEntry(2))],
    );
    let project = fixture.state.app.tree().projects[0].id.clone();
    let other = fixture
        .state
        .app
        .new_session(project, Scope::Project)
        .unwrap();
    let request = fixture
        .backend
        .calls()
        .last()
        .and_then(Call::as_new_session)
        .map(|(request, ..)| request)
        .unwrap();
    let created = BackendEvent::SessionCreated {
        request,
        session: other.clone(),
        backend_session: BackendSessionId::new("b-2"),
        config: Vec::new(),
    };
    let updates = [
        TranscriptRecord::UserText("Another question".into()),
        TranscriptRecord::AgentText("Another answer".into()),
        TranscriptRecord::AgentThought(format!("Other thoughts. {LONG_THOUGHT}")),
    ];
    apply(&mut fixture.state, [Message::Backend(created)]);
    for record in updates {
        feed(&mut fixture.state, &other, record);
    }

    // The other session's thought sits at the same index and is not expanded.
    let mut ui = simulator(view(&fixture.state));
    ui.find("expand").unwrap();
    assert!(ui.find("collapse").is_err());
    drop(ui);

    apply(
        &mut fixture.state,
        [crate::app::Message::SelectSession(fixture.session.clone())],
    );
    let mut ui = simulator(view(&fixture.state));
    ui.find("collapse").unwrap();
    ui.find(LONG_THOUGHT).unwrap();
}

#[test]
fn enter_submits_and_shift_enter_inserts_a_newline() {
    let fixture = fixture(Vec::new());
    let prompt = Id::new("prompt");

    let mut ui = simulator(view(&fixture.state));
    let _ = ui.tap_key(key::Named::Enter);
    let unfocused: Vec<Message> = ui.into_messages().collect();
    assert!(!unfocused.contains(&session(SessionMessage::Submit)));

    let mut ui = simulator(view(&fixture.state));
    ui.click(prompt.clone()).unwrap();
    let _ = ui.typewrite("hi");
    let _ = ui.tap_key(key::Named::Enter);
    let messages: Vec<Message> = ui.into_messages().collect();
    assert!(
        messages.contains(&session(SessionMessage::Prompt(text_editor::Action::Edit(
            text_editor::Edit::Insert('h')
        ))))
    );
    assert_eq!(messages.last(), Some(&session(SessionMessage::Submit)));

    let mut ui = simulator(view(&fixture.state));
    ui.click(prompt).unwrap();
    let _ = ui.simulate([press(Key::Named(key::Named::Enter), None, Modifiers::SHIFT)]);
    let messages: Vec<Message> = ui.into_messages().collect();
    assert!(!messages.contains(&session(SessionMessage::Submit)));
    assert_eq!(
        messages.last(),
        Some(&session(SessionMessage::Prompt(text_editor::Action::Edit(
            text_editor::Edit::Enter
        ))))
    );
}

#[test]
fn command_and_a_digit_in_the_prompt_select_a_tab_instead_of_typing() {
    let fixture = fixture(conversation());
    let mut ui = simulator(view(&fixture.state));

    ui.click(Id::new("prompt")).unwrap();
    let _ = ui.simulate([press(
        Key::Character("1".into()),
        Some("1"),
        Modifiers::COMMAND,
    )]);
    let messages: Vec<Message> = ui.into_messages().collect();

    assert_eq!(messages.last(), Some(&Message::SelectTab(Tab::Projects)));
    assert!(
        !messages.contains(&session(SessionMessage::Prompt(text_editor::Action::Edit(
            text_editor::Edit::Insert('1')
        ))))
    );
}

#[test]
fn command_and_f_in_the_prompt_open_the_search_panel_instead_of_typing() {
    let fixture = fixture(conversation());
    let mut ui = simulator(view(&fixture.state));

    ui.click(Id::new("prompt")).unwrap();
    let _ = ui.simulate([press(
        Key::Character("f".into()),
        Some("f"),
        Modifiers::COMMAND,
    )]);
    let messages: Vec<Message> = ui.into_messages().collect();

    assert_eq!(messages.last(), Some(&Message::Jump(JumpMessage::Open)));
    assert!(
        !messages.contains(&session(SessionMessage::Prompt(text_editor::Action::Edit(
            text_editor::Edit::Insert('f')
        ))))
    );
}

#[test]
fn command_and_k_in_the_prompt_opens_no_panel() {
    let fixture = fixture(conversation());
    let mut ui = simulator(view(&fixture.state));

    ui.click(Id::new("prompt")).unwrap();
    let _ = ui.simulate([press(
        Key::Character("k".into()),
        Some("k"),
        Modifiers::COMMAND,
    )]);
    let messages: Vec<Message> = ui.into_messages().collect();

    assert!(!messages.contains(&Message::Jump(JumpMessage::Open)));
}

#[test]
fn submitting_sends_the_prompt_and_clears_the_editor() {
    let mut fixture = fixture(Vec::new());
    apply(
        &mut fixture.state,
        "  Run it"
            .chars()
            .map(text_editor::Edit::Insert)
            .chain([text_editor::Edit::Enter, text_editor::Edit::Enter])
            .map(|edit| session(SessionMessage::Prompt(text_editor::Action::Edit(edit))))
            .chain([session(SessionMessage::Attached(
                fixture.session.clone(),
                vec![PathBuf::from("/tmp/notes.txt")],
            ))]),
    );
    let prepare = update(&mut fixture.state, session(SessionMessage::Submit));
    apply(&mut fixture.state, [first_message(prepare)]);
    fixture.answer_files();

    let prompt = fixture
        .backend
        .calls()
        .into_iter()
        .rev()
        .find_map(|call| match call {
            Call::Prompt { content, .. } => Some(content),
            _ => None,
        });
    let prompt = prompt.unwrap();
    assert_eq!(prompt.len(), 2);
    assert_eq!(prompt.first(), Some(&PromptContent::Text("Run it".into())));
    let entries = fixture.state.app.session_view().unwrap().entries.to_vec();
    assert!(matches!(
        entries.last(),
        Some(Entry::User { text, attachments })
            if text == "Run it" && attachments.len() == 1
    ));
    assert_eq!(composer_of(&fixture.state).prompt.text(), "");
    assert!(composer_of(&fixture.state).attachments.is_empty());
    assert_eq!(fixture.state.error, None);
}

/// Where a scrollable stands: its viewport, its content and how far the content is
/// moved up.
#[derive(Debug, Default, Clone, Copy)]
struct Scrolled {
    bounds: Rectangle,
    content_bounds: Size,
    translation: Vector,
}

/// Where the scrollable `id` of `ui` stands once the window drew its next frame, which is
/// when iced's scrollables take up where an operation or the wheel moved them.
fn scrolled(
    ui: &mut UserInterface<'_, Message, iced::Theme, iced::Renderer>,
    renderer: &mut iced::Renderer,
    id: &Id,
) -> Scrolled {
    let _ = crate::test_support::update_ui(
        ui,
        &[iced::Event::Window(iced::window::Event::RedrawRequested(
            iced::time::Instant::now(),
        ))],
        mouse::Cursor::Unavailable,
        renderer,
        &mut Vec::new(),
    );
    let mut read = ReadScroll {
        id: id.clone(),
        found: None,
    };
    ui.operate(renderer, &mut read);
    read.found.unwrap()
}

/// Reads where the scrollable `id` stands.
struct ReadScroll {
    id: Id,
    found: Option<Scrolled>,
}

impl Operation for ReadScroll {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        content_bounds: Size,
        translation: Vector,
        _state: &mut dyn Scrollable,
    ) {
        if id == Some(&self.id) {
            self.found = Some(Scrolled {
                bounds,
                content_bounds,
                translation,
            });
        }
    }
}

#[test]
fn submitting_scrolls_the_transcript_to_its_end() {
    let mut fixture =
        fixture((0..60).map(|turn| TranscriptRecord::UserText(format!("Question number {turn}"))));
    let mut renderer = futures::executor::block_on(<iced::Renderer as Headless>::new(
        iced::advanced::renderer::Settings::default(),
        None,
    ))
    .unwrap();
    let mut ui = UserInterface::build(
        view(&fixture.state),
        Size::new(1024.0, 768.0),
        user_interface::Cache::default(),
        &mut renderer,
    );
    // The user scrolls up to read an earlier turn.
    let _ = crate::test_support::update_ui(
        &mut ui,
        &[iced::Event::Mouse(mouse::Event::WheelScrolled {
            delta: mouse::ScrollDelta::Lines { x: 0.0, y: 10.0 },
        })],
        mouse::Cursor::Available(Point::new(512.0, 300.0)),
        &mut renderer,
        &mut Vec::new(),
    );
    let cache = ui.into_cache();

    apply(
        &mut fixture.state,
        "Run it".chars().map(|c| {
            session(SessionMessage::Prompt(text_editor::Action::Edit(
                text_editor::Edit::Insert(c),
            )))
        }),
    );
    fixture.state.session.visible = Some(Visible {
        bottom: 500.0,
        height: 600.0,
        width: 1024.0,
    });
    let task = super::update(&mut fixture.state, SessionMessage::Submit);
    // The rows at the end are laid out at once, before the scrollable reports itself.
    assert!(fixture.state.session.visible.unwrap().bottom.abs() < 1e-3);
    let mut ui = UserInterface::build(
        view(&fixture.state),
        Size::new(1024.0, 768.0),
        cache,
        &mut renderer,
    );
    let id = fixture.state.session.scroll.clone();
    let before = scrolled(&mut ui, &mut renderer, &id);
    let end = before.content_bounds.height - before.bounds.height;
    assert!(end > 0.0, "the transcript is taller than its viewport");
    assert!(before.translation.y < end, "the user scrolled up");

    let mut actions = runtime::task::into_stream(task).unwrap();
    let Some(runtime::Action::Widget(mut snap)) = futures::executor::block_on(actions.next())
    else {
        panic!("submitting returns a widget operation");
    };
    ui.operate(&renderer, snap.as_mut());

    let after = scrolled(&mut ui, &mut renderer, &id);
    assert!(
        (after.translation.y - end).abs() < 0.5,
        "the transcript shows its end, it stands at {} of {end}",
        after.translation.y
    );
}

#[test]
fn coming_back_to_the_session_tab_shows_the_transcripts_end() {
    let mut fixture = long_transcript();
    let mut renderer = futures::executor::block_on(<iced::Renderer as Headless>::new(
        iced::advanced::renderer::Settings::default(),
        None,
    ))
    .unwrap();
    let size = Size::new(1024.0, 768.0);
    let mut ui = UserInterface::build(
        view(&fixture.state),
        size,
        user_interface::Cache::default(),
        &mut renderer,
    );
    let mut messages = Vec::new();
    let _ = crate::test_support::update_ui(
        &mut ui,
        &[iced::Event::Mouse(mouse::Event::WheelScrolled {
            delta: mouse::ScrollDelta::Lines { x: 0.0, y: 10.0 },
        })],
        mouse::Cursor::Available(Point::new(512.0, 300.0)),
        &mut renderer,
        &mut messages,
    );
    let mut cache = ui.into_cache();
    apply(&mut fixture.state, messages);
    let scrolled_up = fixture.state.session.visible.unwrap();
    assert!(scrolled_up.bottom > 0.0);

    for tab in [Tab::Projects, Tab::Env] {
        fixture.state.session.visible = Some(scrolled_up);
        apply(&mut fixture.state, [Message::SelectTab(tab)]);
        let ui = UserInterface::build(view(&fixture.state), size, cache, &mut renderer);
        let away = ui.into_cache();
        apply(&mut fixture.state, [Message::SelectTab(Tab::Session)]);
        let mut ui = UserInterface::build(view(&fixture.state), size, away, &mut renderer);

        let found = scrolled(
            &mut ui,
            &mut renderer,
            &fixture.state.session.scroll.clone(),
        );
        let end = found.content_bounds.height - found.bounds.height;
        assert!(
            (found.translation.y - end).abs() < 0.5,
            "back from {tab:?}, the transcript shows its end"
        );
        // The rows laid out are those at the end, where the transcript stands.
        assert!(fixture.state.session.visible.unwrap().bottom.abs() < 1e-3);
        cache = ui.into_cache();
    }
}

/// A session of 400 prompts, `prompt 0` to `prompt 399`.
fn long_transcript() -> Fixture {
    fixture((0..400).map(|n| TranscriptRecord::UserText(format!("prompt {n}"))))
}

/// The transcript's viewport scrolled as far up as it goes.
const AT_THE_TOP: Visible = Visible {
    bottom: 1.0e6,
    height: 768.0,
    width: 800.0,
};

#[test]
fn the_latest_button_shows_only_while_scrolled_away_from_the_end() {
    let mut fixture = long_transcript();
    assert!(
        simulator(view(&fixture.state))
            .find(Id::new("to-latest"))
            .is_err()
    );

    apply(
        &mut fixture.state,
        [session(SessionMessage::Scrolled(AT_THE_TOP))],
    );
    simulator(view(&fixture.state))
        .find(Id::new("to-latest"))
        .unwrap();

    // Close to the end counts as at the end.
    apply(
        &mut fixture.state,
        [session(SessionMessage::Scrolled(Visible {
            bottom: 40.0,
            ..AT_THE_TOP
        }))],
    );
    assert!(
        simulator(view(&fixture.state))
            .find(Id::new("to-latest"))
            .is_err()
    );
}

#[test]
fn the_latest_button_showing_keeps_where_the_transcript_stands() {
    let mut fixture = long_transcript();
    let mut renderer = futures::executor::block_on(<iced::Renderer as Headless>::new(
        iced::advanced::renderer::Settings::default(),
        None,
    ))
    .unwrap();
    let size = Size::new(1024.0, 768.0);
    let mut ui = UserInterface::build(
        view(&fixture.state),
        size,
        user_interface::Cache::default(),
        &mut renderer,
    );
    let mut messages = Vec::new();
    let _ = crate::test_support::update_ui(
        &mut ui,
        &[iced::Event::Mouse(mouse::Event::WheelScrolled {
            delta: mouse::ScrollDelta::Lines { x: 0.0, y: 10.0 },
        })],
        mouse::Cursor::Available(Point::new(512.0, 300.0)),
        &mut renderer,
        &mut messages,
    );
    let cache = ui.into_cache();
    apply(&mut fixture.state, messages);
    assert!(fixture.state.session.visible.unwrap().bottom > LATEST_SLACK);

    let mut ui = UserInterface::build(view(&fixture.state), size, cache, &mut renderer);

    let found = scrolled(
        &mut ui,
        &mut renderer,
        &fixture.state.session.scroll.clone(),
    );
    let end = found.content_bounds.height - found.bounds.height;
    assert!(
        found.translation.y < end - LATEST_SLACK,
        "the transcript stays scrolled up, at {} of {end}",
        found.translation.y
    );
}

#[test]
fn a_click_on_latest_scrolls_to_the_end() {
    let mut fixture = long_transcript();
    apply(
        &mut fixture.state,
        [session(SessionMessage::Scrolled(AT_THE_TOP))],
    );
    let mut ui = simulator(view(&fixture.state));

    ui.click(LATEST).unwrap();

    assert_eq!(
        ui.into_messages().collect::<Vec<_>>(),
        [session(SessionMessage::ToLatest)]
    );
    let task = super::update(&mut fixture.state, SessionMessage::ToLatest);
    assert!(task.units() > 0);
    assert!(fixture.state.session.visible.unwrap().bottom.abs() < 1e-3);
}

#[test]
fn the_wheel_beside_the_latest_button_still_scrolls_the_transcript() {
    let mut fixture = long_transcript();
    apply(
        &mut fixture.state,
        [session(SessionMessage::Scrolled(AT_THE_TOP))],
    );
    let mut ui = simulator(view(&fixture.state));
    let button = ui.find(Id::new("to-latest")).unwrap().bounds();

    ui.point_at(Point::new(button.x - 60.0, button.center_y()));
    // The transcript stands at its end, so the wheel turns towards the older entries.
    let _ = ui.simulate([iced::Event::Mouse(mouse::Event::WheelScrolled {
        delta: mouse::ScrollDelta::Lines { x: 0.0, y: 3.0 },
    })]);

    assert!(
        ui.into_messages()
            .any(|message| matches!(message, Message::Session(SessionMessage::Scrolled(_))))
    );
}

#[test]
fn a_long_transcript_lays_out_only_its_end() {
    let fixture = long_transcript();
    let mut ui = simulator(view(&fixture.state));

    ui.find("prompt 399").unwrap();
    assert!(ui.find("prompt 0").is_err());
}

#[test]
fn scrolling_to_the_top_brings_the_first_entries_in() {
    let mut fixture = long_transcript();
    apply(
        &mut fixture.state,
        [session(SessionMessage::Scrolled(AT_THE_TOP))],
    );
    let mut ui = simulator(view(&fixture.state));

    ui.find("prompt 0").unwrap();
    assert!(ui.find("prompt 399").is_err());
}

#[test]
fn a_measured_row_is_laid_out_at_its_measured_height() {
    let mut fixture = long_transcript();
    apply(
        &mut fixture.state,
        [
            // At the end, where the first row is not laid out yet.
            session(SessionMessage::Scrolled(Visible {
                bottom: 0.0,
                ..AT_THE_TOP
            })),
            session(SessionMessage::Measured(
                fixture.session.clone(),
                RowKey::Conversation(0),
                5000.0,
            )),
            session(SessionMessage::Scrolled(AT_THE_TOP)),
        ],
    );
    let mut ui = simulator(view(&fixture.state));

    ui.find("prompt 0").unwrap();
    // The first row fills the viewport and its overscan, so the next one is left out.
    assert!(ui.find("prompt 1").is_err());
}

/// The rows the transcript of `state` reports as measured in one frame drawn with the
/// widget state of `cache`, and the cache to draw the next frame with.
fn measured_in_a_frame(
    state: &State,
    renderer: &mut iced::Renderer,
    cache: user_interface::Cache,
) -> (HashSet<RowKey>, user_interface::Cache) {
    let mut ui = UserInterface::build(view(state), Size::new(1024.0, 768.0), cache, renderer);
    let mut messages = Vec::new();
    let _ = crate::test_support::update_ui(
        &mut ui,
        &[iced::Event::Window(iced::window::Event::RedrawRequested(
            iced::time::Instant::now(),
        ))],
        mouse::Cursor::Unavailable,
        renderer,
        &mut messages,
    );
    let measured = messages
        .into_iter()
        .filter_map(|message| match message {
            Message::Session(SessionMessage::Measured(_, key, _)) => Some(key),
            _ => None,
        })
        .collect();
    (measured, ui.into_cache())
}

#[test]
fn every_row_that_slides_into_the_window_is_measured() {
    let mut fixture = long_transcript();
    let mut renderer = futures::executor::block_on(<iced::Renderer as Headless>::new(
        iced::advanced::renderer::Settings::default(),
        None,
    ))
    .unwrap();
    let at = |bottom| Visible {
        bottom,
        ..AT_THE_TOP
    };
    apply(
        &mut fixture.state,
        [session(SessionMessage::Scrolled(at(3000.0)))],
    );
    let (first, cache) = measured_in_a_frame(
        &fixture.state,
        &mut renderer,
        user_interface::Cache::default(),
    );
    assert!(!first.is_empty(), "the rows laid out report themselves");
    apply(
        &mut fixture.state,
        first.iter().map(|key| {
            session(SessionMessage::Measured(
                fixture.session.clone(),
                *key,
                58.0,
            ))
        }),
    );

    // A few rows further up: rows come in at the top and as many leave at the bottom.
    apply(
        &mut fixture.state,
        [session(SessionMessage::Scrolled(at(3600.0)))],
    );
    let (second, _) = measured_in_a_frame(&fixture.state, &mut renderer, cache);

    let mut ui = simulator(view(&fixture.state));
    let laid_out: Vec<RowKey> = (0..400)
        .filter(|n| ui.find(format!("prompt {n}").as_str()).is_ok())
        .map(RowKey::Conversation)
        .collect();
    let came_in: Vec<&RowKey> = laid_out.iter().filter(|key| !first.contains(key)).collect();
    assert!(!came_in.is_empty(), "the window moved");
    for key in came_in {
        assert!(
            second.contains(key),
            "{key:?} came in without being measured"
        );
    }
}

#[test]
fn a_row_that_stays_in_the_sliding_window_keeps_its_state() {
    let mut fixture = long_transcript();
    let mut renderer = futures::executor::block_on(<iced::Renderer as Headless>::new(
        iced::advanced::renderer::Settings::default(),
        None,
    ))
    .unwrap();
    let at = |bottom| Visible {
        bottom,
        ..AT_THE_TOP
    };
    apply(
        &mut fixture.state,
        [session(SessionMessage::Scrolled(at(3000.0)))],
    );
    let (first, cache) = measured_in_a_frame(
        &fixture.state,
        &mut renderer,
        user_interface::Cache::default(),
    );
    apply(
        &mut fixture.state,
        first.iter().map(|key| {
            session(SessionMessage::Measured(
                fixture.session.clone(),
                *key,
                58.0,
            ))
        }),
    );

    apply(
        &mut fixture.state,
        [session(SessionMessage::Scrolled(at(3600.0)))],
    );
    let (second, _) = measured_in_a_frame(&fixture.state, &mut renderer, cache);

    assert!(!second.is_empty(), "the window moved");
    let again: Vec<&RowKey> = second.iter().filter(|key| first.contains(key)).collect();
    assert!(
        again.is_empty(),
        "rows that stayed reported themselves again: {again:?}"
    );
}

/// The first row of the window the transcript of `state` keeps.
fn first_shown(state: &State) -> usize {
    state.session.shown.as_ref().unwrap().window.rows.start
}

/// The transcript's viewport `bottom` above its end.
fn scrolled_to(bottom: f32) -> Message {
    session(SessionMessage::Scrolled(Visible {
        bottom,
        ..AT_THE_TOP
    }))
}

#[test]
fn a_scroll_by_a_notch_keeps_the_rows_laid_out() {
    let mut fixture = long_transcript();
    apply(&mut fixture.state, [scrolled_to(3000.0)]);
    let before = first_shown(&fixture.state);

    apply(&mut fixture.state, [scrolled_to(3060.0)]);
    assert_eq!(first_shown(&fixture.state), before);
    apply(&mut fixture.state, [scrolled_to(2940.0)]);
    assert_eq!(first_shown(&fixture.state), before);
}

#[test]
fn while_the_user_selects_a_scroll_keeps_the_first_row_laid_out() {
    let mut fixture = long_transcript();
    apply(
        &mut fixture.state,
        [
            scrolled_to(3000.0),
            session(SessionMessage::Selecting(true)),
        ],
    );
    let before = first_shown(&fixture.state);

    apply(&mut fixture.state, [scrolled_to(6000.0)]);
    assert_eq!(first_shown(&fixture.state), before);

    // Once nothing is selected the window follows the viewport again.
    apply(
        &mut fixture.state,
        [session(SessionMessage::Selecting(false))],
    );
    assert!(first_shown(&fixture.state) < before);
}

#[test]
fn while_the_user_selects_streamed_rows_keep_the_first_row_laid_out() {
    let mut fixture = long_transcript();
    apply(
        &mut fixture.state,
        [scrolled_to(0.0), session(SessionMessage::Selecting(true))],
    );
    let before = first_shown(&fixture.state);
    let current = fixture.session.clone();
    for n in 0..30 {
        report(
            &mut fixture.state,
            &current,
            TranscriptRecord::UserText(format!("streamed {n}")),
        );
    }

    let kept = fixture.state.session.shown.as_ref().unwrap();
    assert_eq!(kept.count, 430, "the window was kept for the streamed rows");
    assert_eq!(first_shown(&fixture.state), before);
    let mut ui = simulator(view(&fixture.state));
    ui.find("streamed 29").unwrap();
}

/// What the transcript of `fixture` assumes of the extent of its row `key` now.
fn assumed_extent(fixture: &Fixture, key: RowKey) -> f32 {
    let model = fixture.state.app.session_view().unwrap();
    let all = entries::rows(&model);
    let width = text_width(fixture.state.session.visible);
    let extents = entries::extents(&model, &fixture.state.session.heights, &all, width);
    let index = all.iter().position(|row| row.key == key).unwrap();
    extents[index]
}

#[test]
fn a_row_below_the_viewport_that_turns_out_taller_scrolls_the_view_along() {
    let mut fixture = long_transcript();
    apply(&mut fixture.state, [scrolled_to(3000.0)]);
    let key = RowKey::Conversation(390);
    let grown = assumed_extent(&fixture, key) + 100.0;

    let task = super::update(
        &mut fixture.state,
        SessionMessage::Measured(fixture.session.clone(), key, grown),
    );

    let mut actions = runtime::task::into_stream(task).expect("a scroll");
    let Some(runtime::Action::Widget(mut scroll)) = futures::executor::block_on(actions.next())
    else {
        panic!("the measurement scrolls the transcript");
    };
    let mut renderer = futures::executor::block_on(<iced::Renderer as Headless>::new(
        iced::advanced::renderer::Settings::default(),
        None,
    ))
    .unwrap();
    // A transcript that stands at its end, so the scroll shows as the distance to it.
    let mut ui = UserInterface::build(
        view(&fixture.state),
        Size::new(1024.0, 768.0),
        user_interface::Cache::default(),
        &mut renderer,
    );
    ui.operate(&renderer, scroll.as_mut());
    let found = scrolled(
        &mut ui,
        &mut renderer,
        &fixture.state.session.scroll.clone(),
    );
    let end = found.content_bounds.height - found.bounds.height;
    // Pinned to the end, the content moved down by as much as the row grew.
    assert!(
        (end - found.translation.y - 100.0).abs() < 0.5,
        "the view stands {} above the end",
        end - found.translation.y
    );
    let visible = fixture.state.session.visible.unwrap();
    assert!((visible.bottom - 3100.0).abs() < 1e-3);
}

#[test]
fn a_row_above_the_viewport_that_turns_out_taller_scrolls_nothing() {
    let mut fixture = long_transcript();
    apply(&mut fixture.state, [scrolled_to(3000.0)]);
    let key = RowKey::Conversation(320);
    let grown = assumed_extent(&fixture, key) + 100.0;

    let task = super::update(
        &mut fixture.state,
        SessionMessage::Measured(fixture.session.clone(), key, grown),
    );

    assert!(runtime::task::into_stream(task).is_none());
    let visible = fixture.state.session.visible.unwrap();
    assert!((visible.bottom - 3000.0).abs() < 1e-3);
}

#[test]
fn rows_are_estimated_at_the_width_of_the_frame() {
    let wide = Visible {
        width: 1600.0,
        ..AT_THE_TOP
    };
    let narrow = Visible {
        width: 600.0,
        ..AT_THE_TOP
    };

    assert!((text_width(None) - FRAME_WIDTH).abs() < 1e-3);
    assert!((text_width(Some(wide)) - FRAME_WIDTH).abs() < 1e-3);
    assert!((text_width(Some(narrow)) - (600.0 - 2.0 * MARGIN_X)).abs() < 1e-3);
}

#[test]
fn a_short_session_shows_all_its_rows_after_a_long_one_was_scrolled_up() {
    let mut fixture = long_transcript();
    apply(
        &mut fixture.state,
        [session(SessionMessage::Scrolled(AT_THE_TOP))],
    );
    let project = fixture.state.app.tree().projects[0].id.clone();
    let other = fixture
        .state
        .app
        .new_session(project, Scope::Project)
        .unwrap();
    let request = fixture
        .backend
        .calls()
        .last()
        .and_then(Call::as_new_session)
        .map(|(request, ..)| request)
        .unwrap();
    let created = BackendEvent::SessionCreated {
        request,
        session: other.clone(),
        backend_session: BackendSessionId::new("b-2"),
        config: Vec::new(),
    };
    let updates = [
        TranscriptRecord::UserText("the first question".into()),
        TranscriptRecord::AgentThought("thinking it over".into()),
        TranscriptRecord::UserText("the last question".into()),
    ];
    apply(&mut fixture.state, [Message::Backend(created)]);
    for record in updates {
        feed(&mut fixture.state, &other, record);
    }
    apply(
        &mut fixture.state,
        [crate::app::Message::SelectSession(other)],
    );

    // The viewport still stands where the long session was scrolled to.
    let mut ui = simulator(view(&fixture.state));
    ui.find("the first question").unwrap();
    ui.find("the last question").unwrap();
}

#[test]
fn streamed_text_after_measured_rows_is_laid_out() {
    let mut fixture = long_transcript();
    apply(
        &mut fixture.state,
        [
            session(SessionMessage::Scrolled(Visible {
                bottom: 0.0,
                ..AT_THE_TOP
            })),
            session(SessionMessage::Measured(
                fixture.session.clone(),
                RowKey::Conversation(399),
                58.0,
            )),
            session(SessionMessage::Measured(
                fixture.session.clone(),
                RowKey::Conversation(398),
                58.0,
            )),
        ],
    );
    let current = fixture.session.clone();
    report(
        &mut fixture.state,
        &current,
        TranscriptRecord::AgentText("the streamed answer".into()),
    );
    let mut ui = simulator(view(&fixture.state));

    ui.find("the streamed answer").unwrap();
}

#[test]
fn a_measurement_is_kept_for_the_session_it_was_laid_out_in() {
    let mut fixture = long_transcript();
    let laid_out = fixture.session.clone();
    let other = SessionId::new();
    apply(
        &mut fixture.state,
        [session(SessionMessage::Measured(
            other.clone(),
            RowKey::Conversation(0),
            5000.0,
        ))],
    );

    let heights = &fixture.state.session.heights;
    assert_eq!(heights.get(&laid_out, RowKey::Conversation(0)), None);
    assert_eq!(
        heights
            .get(&other, RowKey::Conversation(0))
            .map(f32::to_bits),
        Some(5000.0_f32.to_bits())
    );
}

#[test]
fn a_new_width_forgets_the_measured_heights() {
    let mut fixture = long_transcript();
    let narrower = Visible {
        width: 640.0,
        ..AT_THE_TOP
    };
    apply(
        &mut fixture.state,
        [
            session(SessionMessage::Scrolled(AT_THE_TOP)),
            session(SessionMessage::Measured(
                fixture.session.clone(),
                RowKey::Conversation(0),
                5000.0,
            )),
            session(SessionMessage::Scrolled(narrower)),
        ],
    );
    let mut ui = simulator(view(&fixture.state));

    // Text wraps differently at another width, so the first row is estimated again.
    ui.find("prompt 1").unwrap();
}

#[test]
fn streamed_text_at_the_end_is_laid_out() {
    let mut fixture = long_transcript();
    let current = fixture.session.clone();
    report(
        &mut fixture.state,
        &current,
        TranscriptRecord::AgentText("the streamed answer".into()),
    );
    let mut ui = simulator(view(&fixture.state));

    ui.find("the streamed answer").unwrap();
}

#[test]
fn an_orchestrators_long_timeline_lays_out_only_its_end() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    let orchestrator = fixture.orchestrator.clone();
    for n in 0..400 {
        report(
            &mut fixture.state,
            &orchestrator,
            TranscriptRecord::UserText(format!("prompt {n}")),
        );
    }
    let mut ui = simulator(view(&fixture.state));

    ui.find("prompt 399").unwrap();
    assert!(ui.find("prompt 0").is_err());
}

#[test]
fn an_empty_prompt_without_attachments_is_not_sent() {
    let mut fixture = fixture(Vec::new());
    apply(
        &mut fixture.state,
        [text_editor::Edit::Insert(' '), text_editor::Edit::Enter]
            .map(|edit| session(SessionMessage::Prompt(text_editor::Action::Edit(edit)))),
    );

    let mut ui = simulator(view(&fixture.state));
    ui.click("Send").unwrap();
    assert_eq!(ui.into_messages().count(), 0, "Send is disabled");
    apply(&mut fixture.state, [session(SessionMessage::Submit)]);

    assert_eq!(composer_of(&fixture.state).prompt.text(), " \n");
    assert!(
        !fixture
            .backend
            .calls()
            .iter()
            .any(|call| matches!(call, Call::Prompt { .. }))
    );
    assert!(!fixture.state.app.session_view().unwrap().running());
}

/// The current session of a state whose turn Partitur's close interrupted, on the Session tab.
fn interrupted(dir: &TempDir) -> State {
    let mut state = state_after_interrupted_turn(dir);
    state.tab = Tab::Session;
    state
}

fn type_into_prompt(state: &mut State, typed: char) {
    apply(
        state,
        [session(SessionMessage::Prompt(text_editor::Action::Edit(
            text_editor::Edit::Insert(typed),
        )))],
    );
}

#[test]
fn an_interrupted_session_offers_resume_in_place_of_send() {
    let dir = temp_dir();
    let mut state = interrupted(&dir);

    let mut ui = simulator(view(&state));
    assert!(ui.find("Send").is_err());
    assert_eq!(
        placeholder(&state.app.session_view().unwrap()),
        "Enter resumes, or type a prompt"
    );
    ui.find("resume").unwrap();
    ui.click("Resume").unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    assert_eq!(messages, [session(SessionMessage::Submit)]);
    apply(&mut state, messages);

    let view = state.app.session_view().unwrap();
    assert!(view.running());
    assert!(matches!(
        view.entries.last(),
        Some(Entry::User { text, .. }) if text == RESUME_PROMPT
    ));
}

#[test]
fn enter_in_a_blank_prompt_of_an_interrupted_session_resumes_it() {
    let dir = temp_dir();
    let mut state = interrupted(&dir);
    type_into_prompt(&mut state, ' ');

    apply(&mut state, [session(SessionMessage::Submit)]);

    assert!(state.app.session_view().unwrap().running());
    assert_eq!(composer_of(&state).prompt.text().trim(), "");
}

#[test]
fn typing_into_an_interrupted_session_turns_resume_back_into_send() {
    let dir = temp_dir();
    let mut state = interrupted(&dir);
    type_into_prompt(&mut state, 'x');

    let mut ui = simulator(view(&state));
    ui.find("Send").unwrap();
    assert!(ui.find("Resume").is_err());
}

#[test]
fn an_interrupted_session_with_attachments_offers_send() {
    let dir = temp_dir();
    let mut state = interrupted(&dir);
    let id = state.app.current_session().unwrap();
    apply(
        &mut state,
        [session(SessionMessage::Attached(
            id,
            vec![PathBuf::from("/tmp/a.png")],
        ))],
    );

    let mut ui = simulator(view(&state));
    ui.find("Send").unwrap();
    assert!(ui.find("Resume").is_err());
}

#[test]
fn an_idle_session_offers_send_not_resume() {
    let fixture = fixture(Vec::new());

    let mut ui = simulator(view(&fixture.state));
    ui.find("Send").unwrap();
    assert!(ui.find("Resume").is_err());
    assert_ne!(
        placeholder(&fixture.state.app.session_view().unwrap()),
        "Enter resumes, or type a prompt"
    );
}

#[test]
fn attachments_show_as_chips_that_can_be_removed() {
    let mut fixture = fixture(Vec::new());
    apply(
        &mut fixture.state,
        [session(SessionMessage::Attached(
            fixture.session.clone(),
            vec![PathBuf::from("/tmp/a.png"), PathBuf::from("/tmp/b.txt")],
        ))],
    );
    let mut ui = simulator(view(&fixture.state));
    ui.find("a.png").unwrap();
    ui.find("b.txt").unwrap();

    ui.click(Id::new("remove-attachment-0")).unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    assert_eq!(messages, [session(SessionMessage::RemoveAttachment(0))]);
    apply(&mut fixture.state, messages);

    assert_eq!(
        composer_of(&fixture.state).attachments,
        [PathBuf::from("/tmp/b.txt")]
    );
}

/// The first message `task` produces, driven to completion here; the thumbnails decoded
/// alongside are skipped.
fn first_message(task: Task<Message>) -> Message {
    let mut actions = runtime::task::into_stream(task).unwrap();
    loop {
        match futures::executor::block_on(actions.next()) {
            Some(runtime::Action::Output(Message::Thumbnail(..))) => {}
            Some(runtime::Action::Output(message)) => return message,
            Some(_) => {}
            None => panic!("the task ended without a message"),
        }
    }
}

fn pixel() -> Image {
    Image {
        width: 1,
        height: 1,
        rgba: vec![0, 0, 0, 255],
    }
}

#[test]
fn the_paste_key_in_the_prompt_reads_the_clipboard() {
    let fixture = fixture(Vec::new());
    let mut ui = simulator(view(&fixture.state));
    ui.click(Id::new("prompt")).unwrap();
    let _ = ui.simulate([press(Key::Character("v".into()), None, Modifiers::COMMAND)]);
    let messages: Vec<Message> = ui.into_messages().collect();
    assert!(messages.contains(&session(SessionMessage::Paste)));
    assert!(
        !messages.iter().any(|message| matches!(
            message,
            Message::Session(SessionMessage::Prompt(text_editor::Action::Edit(
                text_editor::Edit::Paste(_)
            )))
        )),
        "the text box does not paste on its own"
    );
}

#[test]
fn the_paste_key_reads_the_clipboard_while_a_turn_runs() {
    let mut fixture = fixture(Vec::new());
    shown_composer(&mut fixture.state).prompt = text_editor::Content::with_text("go");
    apply(&mut fixture.state, [session(SessionMessage::Submit)]);
    assert!(fixture.state.app.session_view().unwrap().running());
    let mut ui = simulator(view(&fixture.state));
    ui.click(Id::new("prompt")).unwrap();
    let _ = ui.simulate([press(Key::Character("v".into()), None, Modifiers::COMMAND)]);
    let messages: Vec<Message> = ui.into_messages().collect();
    assert!(messages.contains(&session(SessionMessage::Paste)));
}

#[test]
fn paste_runs_the_configured_reader() {
    let mut fixture = fixture(Vec::new());
    fixture.state.session.clipboard = || Pasted::Text("hi".into());
    let task = update(&mut fixture.state, session(SessionMessage::Paste));
    assert_eq!(
        first_message(task),
        session(SessionMessage::Pasted(
            fixture.session.clone(),
            Pasted::Text("hi".into())
        ))
    );
}

#[test]
fn pasted_files_become_chips() {
    let mut fixture = fixture(Vec::new());
    apply(
        &mut fixture.state,
        [session(SessionMessage::Pasted(
            fixture.session.clone(),
            Pasted::Files(vec![PathBuf::from("/tmp/a.png")]),
        ))],
    );
    assert_eq!(
        composer_of(&fixture.state).attachments,
        [PathBuf::from("/tmp/a.png")]
    );
    assert_eq!(composer_of(&fixture.state).prompt.text().trim_end(), "");
}

/// Whether the prompt box holds the focus in `ui`.
fn prompt_focused(
    ui: &mut UserInterface<'_, Message, iced::Theme, iced::Renderer>,
    renderer: &iced::Renderer,
) -> bool {
    use iced::advanced::widget::operation::{Outcome, black_box, focusable};
    let mut operation = focusable::is_focused(Id::new("prompt"));
    ui.operate(renderer, &mut black_box(&mut operation));
    matches!(operation.finish(), Outcome::Some(true))
}

#[test]
fn the_prompt_keeps_the_focus_when_a_paste_adds_chips() {
    use iced::advanced::widget::operation::focusable;
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = fixture(Vec::new());
    fixture.store.set_attachment_root(dir.path());
    let mut renderer = futures::executor::block_on(<iced::Renderer as Headless>::new(
        iced::advanced::renderer::Settings::default(),
        None,
    ))
    .unwrap();
    let size = Size::new(1024.0, 768.0);
    let mut ui = UserInterface::build(
        view(&fixture.state),
        size,
        user_interface::Cache::default(),
        &mut renderer,
    );
    ui.operate(&renderer, &mut focusable::focus::<()>(Id::new("prompt")));
    assert!(prompt_focused(&mut ui, &renderer));
    let mut cache = ui.into_cache();

    // An image paste first shows the `pasting…` chip, then the image's own chip.
    let saved = update(
        &mut fixture.state,
        session(SessionMessage::Pasted(
            fixture.session.clone(),
            Pasted::Image(pixel()),
        )),
    );
    let mut ui = UserInterface::build(view(&fixture.state), size, cache, &mut renderer);
    assert!(prompt_focused(&mut ui, &renderer), "while the image saves");
    cache = ui.into_cache();

    apply(&mut fixture.state, [first_message(saved)]);
    let mut ui = UserInterface::build(view(&fixture.state), size, cache, &mut renderer);
    assert!(
        prompt_focused(&mut ui, &renderer),
        "once the image is a chip"
    );
    cache = ui.into_cache();

    // Removing the last chip keeps it as well.
    apply(
        &mut fixture.state,
        [session(SessionMessage::RemoveAttachment(0))],
    );
    let mut ui = UserInterface::build(view(&fixture.state), size, cache, &mut renderer);
    assert!(
        prompt_focused(&mut ui, &renderer),
        "once the chips are gone"
    );
}

#[test]
fn pasted_text_goes_into_the_prompt() {
    let mut fixture = fixture(Vec::new());
    apply(
        &mut fixture.state,
        [session(SessionMessage::Pasted(
            fixture.session.clone(),
            Pasted::Text("fix this".into()),
        ))],
    );
    assert_eq!(
        composer_of(&fixture.state).prompt.text().trim_end(),
        "fix this"
    );
    assert!(composer_of(&fixture.state).attachments.is_empty());
}

#[test]
fn pasting_nothing_changes_nothing() {
    let mut fixture = fixture(Vec::new());
    apply(
        &mut fixture.state,
        [session(SessionMessage::Pasted(
            fixture.session.clone(),
            Pasted::Nothing,
        ))],
    );
    assert!(composer_of(&fixture.state).attachments.is_empty());
    assert_eq!(composer_of(&fixture.state).pasting, 0);
    assert_eq!(composer_of(&fixture.state).prompt.text().trim_end(), "");
}

#[test]
fn a_pasted_image_shows_pending_then_becomes_a_chip() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = fixture(Vec::new());
    fixture.store.set_attachment_root(dir.path());
    let task = update(
        &mut fixture.state,
        session(SessionMessage::Pasted(
            fixture.session.clone(),
            Pasted::Image(pixel()),
        )),
    );
    assert_eq!(composer_of(&fixture.state).pasting, 1);
    simulator(view(&fixture.state)).find("pasting…").unwrap();

    let saved = first_message(task);
    apply(&mut fixture.state, [saved]);
    assert_eq!(composer_of(&fixture.state).pasting, 0);
    let [path] = composer_of(&fixture.state).attachments.as_slice() else {
        panic!("one chip")
    };
    assert!(path.starts_with(dir.path()));
    assert!(std::fs::read(path).unwrap().starts_with(b"\x89PNG"));
    let mut ui = simulator(view(&fixture.state));
    assert!(ui.find("pasting…").is_err());
}

#[test]
fn two_images_pasted_in_a_row_both_attach() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = fixture(Vec::new());
    fixture.store.set_attachment_root(dir.path());
    let first = update(
        &mut fixture.state,
        session(SessionMessage::Pasted(
            fixture.session.clone(),
            Pasted::Image(pixel()),
        )),
    );
    let second = update(
        &mut fixture.state,
        session(SessionMessage::Pasted(
            fixture.session.clone(),
            Pasted::Image(pixel()),
        )),
    );
    assert_eq!(composer_of(&fixture.state).pasting, 2);

    apply(&mut fixture.state, [first_message(first)]);
    assert_eq!(composer_of(&fixture.state).pasting, 1);
    simulator(view(&fixture.state)).find("pasting…").unwrap();
    apply(&mut fixture.state, [first_message(second)]);
    assert_eq!(composer_of(&fixture.state).pasting, 0);
    let attachments = &composer_of(&fixture.state).attachments;
    assert_eq!(attachments.len(), 2);
    assert_ne!(attachments[0], attachments[1]);
}

#[test]
fn a_failed_image_save_clears_pending_and_reports() {
    let mut fixture = fixture(Vec::new());
    shown_composer(&mut fixture.state).pasting = 1;
    let task = update(
        &mut fixture.state,
        session(SessionMessage::PasteSaved(
            fixture.session.clone(),
            Err("cannot save the pasted image: denied".into()),
        )),
    );
    assert_eq!(composer_of(&fixture.state).pasting, 0);
    assert!(composer_of(&fixture.state).attachments.is_empty());
    assert_eq!(
        first_message(task),
        Message::Error("cannot save the pasted image: denied".into())
    );
}

#[test]
fn a_clipboard_arboard_cannot_read_falls_back_to_the_window_clipboard() {
    let mut fixture = fixture(Vec::new());
    let task = update(
        &mut fixture.state,
        session(SessionMessage::Pasted(
            fixture.session.clone(),
            Pasted::Nothing,
        )),
    );
    let mut actions = runtime::task::into_stream(task).unwrap();
    assert!(matches!(
        futures::executor::block_on(actions.next()),
        Some(runtime::Action::Clipboard(_))
    ));
}

#[test]
fn text_from_the_window_clipboard_goes_into_the_prompt() {
    let mut fixture = fixture(Vec::new());
    apply(
        &mut fixture.state,
        [
            session(SessionMessage::PastedText(
                fixture.session.clone(),
                Some("from iced".into()),
            )),
            session(SessionMessage::PastedText(fixture.session.clone(), None)),
        ],
    );
    assert_eq!(
        composer_of(&fixture.state).prompt.text().trim_end(),
        "from iced"
    );
}

#[test]
fn shift_with_the_paste_key_pastes_plain_text() {
    let fixture = fixture(Vec::new());
    let mut ui = simulator(view(&fixture.state));
    ui.click(Id::new("prompt")).unwrap();
    let _ = ui.simulate([press(
        Key::Character("v".into()),
        None,
        Modifiers::COMMAND | Modifiers::SHIFT,
    )]);
    let messages: Vec<Message> = ui.into_messages().collect();
    assert!(!messages.contains(&session(SessionMessage::Paste)));
}

#[test]
fn a_prompt_is_not_sent_while_a_paste_is_read() {
    let mut fixture = fixture(Vec::new());
    fixture.state.session.clipboard = || Pasted::Files(vec![PathBuf::from("/tmp/a.txt")]);
    shown_composer(&mut fixture.state).prompt = text_editor::Content::with_text("look");
    let read = update(&mut fixture.state, session(SessionMessage::Paste));
    apply(&mut fixture.state, [session(SessionMessage::Submit)]);
    assert!(!sent(&fixture));

    apply(&mut fixture.state, [first_message(read)]);
    let prepare = update(&mut fixture.state, session(SessionMessage::Submit));
    apply(&mut fixture.state, [first_message(prepare)]);
    fixture.answer_files();
    assert!(sent(&fixture));
}

#[test]
fn a_prompt_is_not_sent_while_a_pasted_image_is_saved() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = fixture(Vec::new());
    fixture
        .store
        .set_attachment_root(dir.path().join("attachments"));
    shown_composer(&mut fixture.state).prompt = text_editor::Content::with_text("look");
    let save = update(
        &mut fixture.state,
        session(SessionMessage::Pasted(
            fixture.session.clone(),
            Pasted::Image(pixel()),
        )),
    );
    apply(&mut fixture.state, [session(SessionMessage::Submit)]);
    assert!(!sent(&fixture));

    apply(&mut fixture.state, [first_message(save)]);
    // The image is attached now, so the prompt goes into preparation. The attachment folder
    // lies under a plain file by then, so its copy cannot be written on any platform: the job
    // fails and nothing is sent.
    let blocker = dir.path().join("blocker");
    std::fs::write(&blocker, []).unwrap();
    fixture
        .store
        .set_attachment_root(blocker.join("attachments"));
    let prepare = update(&mut fixture.state, session(SessionMessage::Submit));
    assert!(composer_of(&fixture.state).sending);
    let prepared = first_message(prepare);
    let Message::Session(SessionMessage::Prepared {
        result: Err(error), ..
    }) = &prepared
    else {
        panic!("expected a failed preparation, got {prepared:?}");
    };
    assert!(error.starts_with("cannot attach "));
    let error = error.clone();
    apply(&mut fixture.state, [prepared]);

    assert!(!sent(&fixture));
    assert!(!composer_of(&fixture.state).sending);
    assert_eq!(composer_of(&fixture.state).prompt.text(), "look");
    assert_eq!(composer_of(&fixture.state).attachments.len(), 1);
    assert_eq!(fixture.state.error, Some(error));
}

fn sent(fixture: &Fixture) -> bool {
    fixture
        .backend
        .calls()
        .iter()
        .any(|call| matches!(call, Call::Prompt { .. }))
}

/// The prompts the backend was sent, as the contents of each.
fn prompts(fixture: &Fixture) -> Vec<Vec<PromptContent>> {
    fixture
        .backend
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            Call::Prompt { content, .. } => Some(content),
            _ => None,
        })
        .collect()
}

/// Whether `task` ends without ever producing a message.
fn produces_nothing(task: Task<Message>) -> bool {
    let Some(mut actions) = runtime::task::into_stream(task) else {
        return true;
    };
    loop {
        match futures::executor::block_on(actions.next()) {
            Some(runtime::Action::Output(_)) => return false,
            Some(_) => {}
            None => return true,
        }
    }
}

/// A fixture whose composer holds the prompt "look" and one attached file.
fn with_a_file() -> Fixture {
    let mut fixture = fixture(Vec::new());
    shown_composer(&mut fixture.state).prompt = text_editor::Content::with_text("look");
    shown_composer(&mut fixture.state).attachments = vec![PathBuf::from("/tmp/a.txt")];
    fixture
}

#[test]
fn a_prompt_with_attachments_is_prepared_before_it_is_sent() {
    let mut fixture = with_a_file();
    let task = update(&mut fixture.state, session(SessionMessage::Submit));
    assert!(composer_of(&fixture.state).sending);
    assert!(!sent(&fixture));

    let prepared = first_message(task);
    assert!(matches!(
        &prepared,
        Message::Session(SessionMessage::Prepared { session, text, result: Ok(_), .. })
            if *session == fixture.session && text == "look"
    ));
    apply(&mut fixture.state, [prepared]);
    fixture.answer_files();

    assert_eq!(
        prompts(&fixture),
        [vec![
            PromptContent::Text("look".into()),
            PromptContent::FileLink {
                path: PathBuf::from("/tmp/a.txt")
            }
        ]]
    );
    assert_eq!(composer_of(&fixture.state).prompt.text(), "");
    assert!(composer_of(&fixture.state).attachments.is_empty());
    assert!(!composer_of(&fixture.state).sending);
    assert_eq!(fixture.state.error, None);
}

#[test]
fn a_prompt_without_attachments_is_sent_at_once() {
    let mut fixture = fixture(Vec::new());
    shown_composer(&mut fixture.state).prompt = text_editor::Content::with_text("look");
    let _task = update(&mut fixture.state, session(SessionMessage::Submit));
    fixture.answer_files();
    assert!(sent(&fixture));
    assert!(!composer_of(&fixture.state).sending);
}

#[test]
fn the_composer_says_sending_and_ignores_input_while_preparing() {
    let mut fixture = with_a_file();
    shown_composer(&mut fixture.state).sending = true;
    simulator(view(&fixture.state)).find("sending…").unwrap();

    let ignored = [
        SessionMessage::Submit,
        SessionMessage::Paste,
        SessionMessage::Attach,
        SessionMessage::RemoveAttachment(0),
        SessionMessage::Prompt(text_editor::Action::Edit(text_editor::Edit::Insert('x'))),
    ];
    for message in ignored {
        assert!(produces_nothing(update(
            &mut fixture.state,
            session(message)
        )));
    }
    assert_eq!(composer_of(&fixture.state).prompt.text(), "look");
    assert_eq!(composer_of(&fixture.state).attachments.len(), 1);
    assert_eq!(composer_of(&fixture.state).reading, 0);
    assert!(!sent(&fixture));
}

#[test]
fn a_failed_preparation_keeps_the_composer_and_reports() {
    let mut fixture = with_a_file();
    shown_composer(&mut fixture.state).sending = true;
    apply(
        &mut fixture.state,
        [session(SessionMessage::Prepared {
            session: fixture.session.clone(),
            text: "look".into(),
            files: vec![PathBuf::from("/tmp/a.txt")],
            dir: PathBuf::from("/memory"),
            result: Err("cannot attach x: gone".into()),
        })],
    );
    assert!(!composer_of(&fixture.state).sending);
    assert_eq!(composer_of(&fixture.state).prompt.text(), "look");
    assert_eq!(composer_of(&fixture.state).attachments.len(), 1);
    assert_eq!(
        fixture.state.error.as_deref(),
        Some("cannot attach x: gone")
    );
    assert!(!sent(&fixture));
}

/// The fixture's attachment folder moved under a temporary folder, holding a copy of
/// `a.png` and its preview as a preparation would have written them, with what was sent.
fn with_a_written_copy(fixture: &Fixture, root: &Path) -> (PathBuf, Prepared) {
    fixture.store.set_attachment_root(root);
    let dir = fixture.state.app.attachment_dir(&fixture.session).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("1-a.png"), [1]).unwrap();
    std::fs::write(dir.join("1-a.png.preview.png"), [2]).unwrap();
    let one = Prepared {
        content: PromptContent::image("image/png", &[1]),
        sent: SentAttachment::Image {
            name: "a.png".into(),
            copy: PathBuf::from("1-a.png"),
            preview: Some(PathBuf::from("1-a.png.preview.png")),
        },
    };
    (dir, one)
}

#[test]
fn a_prepared_prompt_for_a_busy_session_is_kept_and_its_copies_removed() {
    let root = tempfile::tempdir().unwrap();
    let mut fixture = with_a_file();
    shown_composer(&mut fixture.state).attachments = vec![PathBuf::from("/tmp/a.png")];
    let (dir, one) = with_a_written_copy(&fixture, root.path());
    fixture.state.app.submit_prompt("x").unwrap();
    fixture.answer_files();
    shown_composer(&mut fixture.state).sending = true;
    let task = update(
        &mut fixture.state,
        session(SessionMessage::Prepared {
            session: fixture.session.clone(),
            text: "look".into(),
            files: vec![PathBuf::from("/tmp/a.png")],
            dir: dir.clone(),
            result: Ok(vec![one]),
        }),
    );

    assert_eq!(prompts(&fixture).len(), 1);
    assert_eq!(composer_of(&fixture.state).prompt.text(), "look");
    assert_eq!(composer_of(&fixture.state).attachments.len(), 1);
    assert!(!composer_of(&fixture.state).sending);
    assert_eq!(
        fixture.state.error.as_deref(),
        Some(AppError::TurnInProgress.to_string().as_str())
    );
    assert!(dir.join("1-a.png").exists());
    assert!(produces_nothing(task));
    assert!(!dir.join("1-a.png").exists());
    assert!(!dir.join("1-a.png.preview.png").exists());
}

#[test]
fn the_copies_of_a_prompt_whose_session_was_deleted_meanwhile_are_removed() {
    let root = tempfile::tempdir().unwrap();
    let mut fixture = with_a_file();
    let (dir, one) = with_a_written_copy(&fixture, root.path());
    shown_composer(&mut fixture.state).sending = true;
    fixture
        .state
        .app
        .delete(fixture.session.clone(), &[])
        .unwrap();
    let task = update(
        &mut fixture.state,
        session(SessionMessage::Prepared {
            session: fixture.session.clone(),
            text: "look".into(),
            files: vec![PathBuf::from("/tmp/a.png")],
            dir: dir.clone(),
            result: Ok(vec![one]),
        }),
    );

    assert!(produces_nothing(task));
    assert!(!dir.join("1-a.png").exists());
    assert!(!dir.join("1-a.png.preview.png").exists());
    assert!(!sent(&fixture));
}

#[test]
fn an_image_sent_through_the_composer_is_copied_sent_and_shown() {
    let root = tempfile::tempdir().unwrap();
    let mut fixture = fixture(Vec::new());
    fixture.store.set_attachment_root(root.path());
    let dir = fixture.state.app.attachment_dir(&fixture.session).unwrap();
    let shot = root.path().join("shot.png");
    image::RgbaImage::from_pixel(4, 2, image::Rgba([200, 0, 0, 255]))
        .save(&shot)
        .unwrap();
    let bytes = std::fs::read(&shot).unwrap();
    shown_composer(&mut fixture.state).prompt = text_editor::Content::with_text("look");
    shown_composer(&mut fixture.state).attachments = vec![shot.clone()];

    let task = update(&mut fixture.state, session(SessionMessage::Submit));
    apply(&mut fixture.state, [first_message(task)]);
    fixture.answer_files();

    assert_eq!(fixture.state.error, None);
    assert_eq!(
        prompts(&fixture),
        [vec![
            PromptContent::Text("look".into()),
            PromptContent::image("image/png", &bytes),
        ]]
    );
    assert_eq!(std::fs::read(dir.join("1-shot.png")).unwrap(), bytes);
    assert!(dir.join("1-shot.png.preview.png").exists());
    let view = fixture.state.app.session_view().unwrap();
    assert_eq!(
        view.entries.last(),
        Some(&Entry::User {
            text: "look".into(),
            attachments: vec![SentAttachment::Image {
                name: "shot.png".into(),
                copy: PathBuf::from("1-shot.png"),
                preview: Some(PathBuf::from("1-shot.png.preview.png")),
            }],
        })
    );
    assert!(composer_of(&fixture.state).attachments.is_empty());
}

#[test]
fn the_prompt_keeps_enter_and_digits_while_sending() {
    let mut fixture = with_a_file();
    shown_composer(&mut fixture.state).sending = true;
    let mut ui = simulator(view(&fixture.state));
    ui.click(Id::new("prompt")).unwrap();
    // A key the box let through would reach the window: Enter approves a waiting gate or
    // a proposed split there, and a digit picks an option of an open question.
    assert_eq!(ui.tap_key(key::Named::Enter), iced::event::Status::Captured);
    assert_eq!(ui.typewrite("2"), iced::event::Status::Captured);
    let messages: Vec<Message> = ui.into_messages().collect();
    apply(&mut fixture.state, messages);
    assert_eq!(composer_of(&fixture.state).prompt.text(), "look");
    assert!(!sent(&fixture));
}

#[test]
fn a_prepared_prompt_goes_to_the_session_it_was_written_in() {
    let mut fixture = fixture(Vec::new());
    let first = fixture.session.clone();
    let project = fixture.state.app.tree().projects[0].id.clone();
    let second = fixture
        .state
        .app
        .new_session(project, Scope::Project)
        .unwrap();
    assert_ne!(first, second);
    assert_eq!(fixture.state.app.current_session(), Some(second));
    apply(
        &mut fixture.state,
        [session(SessionMessage::Prepared {
            session: first.clone(),
            text: "look".into(),
            files: Vec::new(),
            dir: PathBuf::from("/memory"),
            result: Ok(Vec::new()),
        })],
    );
    fixture.answer_files();
    assert_eq!(fixture.state.error, None);
    let sessions: Vec<SessionId> = fixture
        .backend
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            Call::Prompt { session, .. } => Some(session),
            _ => None,
        })
        .collect();
    assert_eq!(sessions, [first]);
}

#[test]
fn a_chip_that_lands_while_sending_stays_for_the_next_prompt() {
    let mut fixture = with_a_file();
    let task = update(&mut fixture.state, session(SessionMessage::Submit));
    apply(
        &mut fixture.state,
        [session(SessionMessage::Attached(
            fixture.session.clone(),
            vec![PathBuf::from("/tmp/late.txt")],
        ))],
    );
    apply(&mut fixture.state, [first_message(task)]);
    fixture.answer_files();

    assert_eq!(
        composer_of(&fixture.state).attachments,
        [PathBuf::from("/tmp/late.txt")]
    );
    assert_eq!(composer_of(&fixture.state).prompt.text(), "");
    assert!(!composer_of(&fixture.state).sending);
    assert_eq!(prompts(&fixture).len(), 1);
}

#[test]
fn answering_a_permission_sends_the_option_to_the_app() {
    let mut fixture = fixture(conversation());
    let mut ui = simulator(view(&fixture.state));

    ui.click("Allow once").unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    assert_eq!(
        messages,
        [session(SessionMessage::AnswerPermission(
            PermissionId(1),
            Some(PermissionOptionId::new("allow"))
        ))]
    );
    apply(&mut fixture.state, messages);

    assert_eq!(
        fixture.backend.calls().last(),
        Some(&Call::RespondPermission {
            session: fixture.session.clone(),
            permission: PermissionId(1),
            answer: PermissionAnswer::Chosen(PermissionOptionId::new("allow")),
        })
    );
    let mut ui = simulator(view(&fixture.state));
    ui.find("answered · Allow once").unwrap();
    assert!(ui.find("Reject").is_err());
}

#[test]
fn choosing_a_model_calls_set_model() {
    let mut fixture = fixture(Vec::new());
    let mut ui = simulator(view(&fixture.state));
    ui.find(Id::new(MODEL)).unwrap();
    ui.find(Id::new(EFFORT)).unwrap();
    // The picked value comes from the pick list's overlay menu, whose entries selectors
    // cannot find; the messages it would send are applied directly.
    drop(ui);

    apply(
        &mut fixture.state,
        [
            session(SessionMessage::SetModel(ConfigValueId::new("opus"))),
            session(SessionMessage::SetEffort(ConfigValueId::new("low"))),
        ],
    );

    let calls = fixture.backend.calls();
    let set: Vec<_> = calls
        .iter()
        .filter_map(|call| match call {
            Call::SetConfig { option, value, .. } => Some((option.clone(), value.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        set,
        [
            (ConfigId::new("model"), ConfigValueId::new("opus")),
            (ConfigId::new("effort"), ConfigValueId::new("low")),
        ]
    );
    assert_eq!(fixture.state.error, None);
}

#[test]
fn the_backend_picker_lists_the_configured_backends_and_selects_the_current() {
    let (backends, default) = two_backends();
    let fixture = fixture_on(backends.clone(), default, Vec::new());
    let model = fixture.state.app.session_view().unwrap();
    assert_eq!(model.backends, backends);

    // A pick list exposes neither its selection nor its menu entries to selectors, so
    // the entries it is built from are checked directly.
    let (options, current) = backend_choices(&model);
    assert_eq!(names(&options), ["claude-main", "claude-work"]);
    assert_eq!(current.map(|choice| choice.id), Some(model.backend.clone()));
    assert_eq!(model.backend, backend_id("claude-main"));
    drop(model);
    let mut ui = simulator(view(&fixture.state));
    ui.find(Id::new(BACKEND)).unwrap();
}

#[test]
fn choosing_another_backend_switches_the_session() {
    let (backends, default) = two_backends();
    let said = [TranscriptRecord::AgentText("Hello".into())];
    let mut fixture = fixture_on(backends, default, said);
    let calls = fixture.backend.calls().len();

    apply(
        &mut fixture.state,
        [session(SessionMessage::SetBackend(backend_id(
            "claude-work",
        )))],
    );

    assert_eq!(fixture.state.error, None);
    // The new agent is asked for a session at once.
    let recorded = fixture.backend.calls();
    assert_eq!(recorded.len(), calls + 1);
    let created = recorded.last().unwrap();
    assert!(matches!(
        created,
        Call::NewSession { backend, .. } if *backend == backend_id("claude-work")
    ));
    let (request, ..) = created.as_new_session().unwrap();
    let model = fixture.state.app.session_view().unwrap();
    assert_eq!(model.backend, backend_id("claude-work"));
    let (_, current) = backend_choices(&model);
    assert_eq!(
        current.map(|choice| choice.id),
        Some(backend_id("claude-work"))
    );
    drop(model);
    let mut ui = simulator(view(&fixture.state));
    // The transcript had an entry, so the switch is noticed.
    ui.find("switched to claude-work; the new agent has no memory of earlier turns")
        .unwrap();
    ui.find(Id::new(BACKEND)).unwrap();
    assert!(ui.find(Id::new(MODEL)).is_err());
    assert!(ui.find(Id::new(EFFORT)).is_err());
    drop(ui);

    // The pickers come back as soon as the new agent reports its options.
    let session = fixture.session.clone();
    apply(
        &mut fixture.state,
        [Message::Backend(BackendEvent::SessionCreated {
            request,
            session,
            backend_session: BackendSessionId::new("work-1"),
            config: config(),
        })],
    );
    let mut ui = simulator(view(&fixture.state));
    ui.find(Id::new(MODEL)).unwrap();
    ui.find(Id::new(EFFORT)).unwrap();
    assert_eq!(fixture.state.error, None);
}

#[test]
fn the_backend_picker_is_disabled_while_running() {
    let (backends, default) = two_backends();
    let mut fixture = fixture_on(backends, default, Vec::new());
    fixture.state.app.submit_prompt("Build it").unwrap();

    // Disabled: the picker takes no clicks, and a switch that gets through anyway is
    // refused with the reason in the error bar.
    let mut ui = simulator(view(&fixture.state));
    ui.find(Id::new(BACKEND)).unwrap();
    ui.find("claude-main").unwrap();
    ui.click(Id::new(BACKEND)).unwrap();
    assert_eq!(ui.into_messages().count(), 0);
    apply(
        &mut fixture.state,
        [session(SessionMessage::SetBackend(backend_id(
            "claude-work",
        )))],
    );

    let error = fixture.state.error.clone().unwrap();
    assert!(error.contains("a turn is still running"), "{error}");
    let model = fixture.state.app.session_view().unwrap();
    assert_eq!(model.backend, backend_id("claude-main"));
}

#[test]
fn switching_to_an_unknown_backend_shows_the_error() {
    let mut fixture = fixture(Vec::new());

    apply(
        &mut fixture.state,
        [session(SessionMessage::SetBackend(backend_id("nope")))],
    );

    let error = fixture.state.error.clone().unwrap();
    assert!(error.contains("nope"), "{error}");
}

#[test]
fn the_picker_offers_configured_backends_for_a_removed_one() {
    let dir = temp_dir();
    let mut state = state_on_removed_backend(&dir);
    state.tab = Tab::Session;
    let model = state.app.session_view().unwrap();
    assert_eq!(model.backend, backend_id("gone"));
    let (options, current) = backend_choices(&model);
    assert_eq!(names(&options), ["claude-main", "claude-work"]);
    assert_eq!(current, None);
    drop(model);

    let mut ui = simulator(view(&state));
    ui.find(Id::new(BACKEND)).unwrap();
}

#[test]
fn without_config_options_the_pickers_are_hidden() {
    let mut fixture = fixture(Vec::new());
    apply(
        &mut fixture.state,
        [Message::Backend(BackendEvent::Update {
            session: fixture.session.clone(),
            update: AgentUpdate::ConfigOptions(Vec::new()),
        })],
    );

    let mut ui = simulator(view(&fixture.state));
    assert!(ui.find(Id::new(MODEL)).is_err());
    assert!(ui.find(Id::new(EFFORT)).is_err());
    ui.find(Id::new(AUTO_ALLOW)).unwrap();
}

#[test]
fn the_auto_allow_toggle_answers_waiting_requests() {
    let mut fixture = fixture(conversation());
    let mut ui = simulator(view(&fixture.state));

    ui.click(Id::new(AUTO_ALLOW)).unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    assert_eq!(messages, [session(SessionMessage::SetAutoAllow(true))]);
    apply(&mut fixture.state, messages);

    assert!(fixture.state.app.session_view().unwrap().auto_allow);
    assert!(matches!(
        fixture.backend.calls().last(),
        Some(Call::RespondPermission { .. })
    ));
}

#[test]
fn the_stop_button_replaces_submit_while_running() {
    let mut fixture = fixture(Vec::new());
    fixture.state.app.submit_prompt("Build it").unwrap();
    fixture.answer_files();

    // Enter sends nothing while the turn runs, so the keys are not named.
    let mut ui = simulator(view(&fixture.state));
    ui.find("Stop").unwrap();
    assert!(ui.find("Send").is_err());
    for hint in ["Enter", "send", "Shift Enter", "newline"] {
        assert!(ui.find(hint).is_err(), "{hint}");
    }
    ui.click("Stop").unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    assert_eq!(messages, [session(SessionMessage::Stop)]);
    apply(&mut fixture.state, messages);
    assert!(matches!(
        fixture.backend.calls().last(),
        Some(Call::Cancel { .. })
    ));

    let ended = BackendEvent::Update {
        session: fixture.session.clone(),
        update: AgentUpdate::TurnEnded(StopReason::Cancelled),
    };
    apply(&mut fixture.state, [Message::Backend(ended)]);
    let mut ui = simulator(view(&fixture.state));
    ui.find("Send").unwrap();
    assert!(ui.find("Stop").is_err());
    for hint in ["Enter", "send", "Shift Enter", "newline"] {
        ui.find(hint).unwrap();
    }
    ui.find("cancelled").unwrap();
}

#[test]
fn a_cancelled_permission_request_says_so() {
    let mut fixture = fixture(conversation());

    apply(
        &mut fixture.state,
        [session(SessionMessage::AnswerPermission(
            PermissionId(1),
            None,
        ))],
    );

    assert_eq!(fixture.state.error, None);
    let mut ui = simulator(view(&fixture.state));
    ui.find("Run cargo test").unwrap();
    ui.find("cancelled").unwrap();
    assert!(ui.find("Allow once").is_err());
}

#[test]
fn enter_does_not_submit_while_the_turn_runs() {
    let mut fixture = fixture(Vec::new());
    fixture.state.app.submit_prompt("Build it").unwrap();
    let waiting = conversation().pop().unwrap();

    for turn in ["running", "waiting"] {
        if turn == "waiting" {
            feed(&mut fixture.state, &fixture.session, waiting.clone());
        }
        shown_composer(&mut fixture.state).prompt = text_editor::Content::new();
        let mut ui = simulator(view(&fixture.state));
        ui.click(Id::new("prompt")).unwrap();
        let _ = ui.typewrite("hi");
        // The box keeps the key although it does nothing with it: a key it let through
        // would be the window's Enter, which approves a proposed split.
        assert_eq!(
            ui.tap_key(key::Named::Enter),
            iced::event::Status::Captured,
            "{turn}"
        );
        let _ = ui.simulate([press(Key::Named(key::Named::Enter), None, Modifiers::SHIFT)]);
        let messages: Vec<Message> = ui.into_messages().collect();
        assert!(
            !messages.contains(&session(SessionMessage::Submit)),
            "{turn}"
        );
        assert_eq!(
            messages.last(),
            Some(&session(SessionMessage::Prompt(text_editor::Action::Edit(
                text_editor::Edit::Enter
            )))),
            "{turn}"
        );
        apply(&mut fixture.state, messages);
        assert_eq!(composer_of(&fixture.state).prompt.text(), "hi\n", "{turn}");
    }
    assert_eq!(fixture.state.error, None);
}

#[test]
fn stop_is_shown_while_a_permission_waits() {
    let mut fixture = fixture(Vec::new());
    fixture.state.app.submit_prompt("Build it").unwrap();
    fixture.answer_files();
    feed(
        &mut fixture.state,
        &fixture.session,
        conversation().pop().unwrap(),
    );

    let mut ui = simulator(view(&fixture.state));
    ui.find("asks you").unwrap();
    ui.find("Stop").unwrap();
    assert!(ui.find("Send").is_err());
    ui.click("Stop").unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    assert_eq!(messages, [session(SessionMessage::Stop)]);
    apply(&mut fixture.state, messages);

    let calls = fixture.backend.calls();
    assert!(matches!(
        calls.as_slice(),
        [
            ..,
            Call::RespondPermission {
                answer: PermissionAnswer::Cancelled,
                ..
            },
            Call::Cancel { .. }
        ]
    ));
}

#[test]
fn send_is_offered_while_only_a_card_pends() {
    let dir = temp_dir();
    for name in ["api", "web"] {
        std::fs::create_dir_all(dir.path().join(name).join(".git")).unwrap();
    }
    let (backends, default) = single_claude();
    let mut fixture = fixture_in(dir, backends, default, Vec::new());
    assert!(fixture.state.app.session_view().unwrap().orchestrator);
    fixture.state.app.submit_prompt("Plan it").unwrap();
    deliver_tool(
        &mut fixture.state,
        fixture.session.clone(),
        OrchestratorTool::ProposeChildren(vec![ProposedChild {
            suggested: partitur_core::Suggested::default(),
            repository: RepositoryId::try_from("api").unwrap(),
            prompt: "Add the endpoint".into(),
            title: "API endpoint".into(),
            title_source: partitur_core::TitleSource::Given,
            base: None,
        }]),
    );
    let ended = BackendEvent::Update {
        session: fixture.session.clone(),
        update: AgentUpdate::TurnEnded(StopReason::EndTurn),
    };
    apply(&mut fixture.state, [Message::Backend(ended)]);

    assert_eq!(fixture.state.error, None);
    let model = fixture.state.app.session_view().unwrap();
    assert_eq!(model.status, Status::WaitingForYou);
    let mut ui = simulator(view(&fixture.state));
    ui.find("1 child session · 1 repo untouched").unwrap();
    ui.find("Send").unwrap();
    assert!(ui.find("Stop").is_err());
}

#[test]
fn the_header_shows_the_breadcrumb_status_and_usage() {
    let fixture = fixture(vec![
        TranscriptRecord::Usage {
            used: 1200,
            size: 200_000,
        },
        TranscriptRecord::Notice("compacted".into()),
        TranscriptRecord::Failed("the agent crashed".into()),
    ]);
    let project = fixture.state.app.tree().projects[0].name.clone();

    let mut ui = simulator(view(&fixture.state));
    ui.find(project).unwrap();
    ui.find("untitled").unwrap();
    ui.find("failed").unwrap();
    ui.find("1k / 200k").unwrap();
    ui.find("compacted").unwrap();
    ui.find("failed: the agent crashed").unwrap();
}

#[test]
fn the_usage_bar_fills_with_the_used_share_of_the_context() {
    assert_eq!(usage_fill(0, 200_000, 80), 0);
    assert_eq!(usage_fill(50_000, 200_000, 80), 20);
    assert_eq!(usage_fill(41_260, 200_000, 80), 16);
    assert_eq!(usage_fill(200_000, 200_000, 80), 80);
    // More than the context holds still fills the bar only once.
    assert_eq!(usage_fill(300_000, 200_000, 80), 80);
    assert_eq!(usage_fill(u64::MAX, u64::MAX, 80), 80);
    // A size the agent did not report leaves it empty.
    assert_eq!(usage_fill(1200, 0, 80), 0);
}

#[test]
fn without_a_reported_usage_none_is_shown() {
    let fixture = fixture(Vec::new());
    let mut ui = simulator(view(&fixture.state));

    assert!(ui.find("0 / 0").is_err());
    ui.find(Id::new(AUTO_ALLOW)).unwrap();
}

#[test]
fn the_header_and_a_child_card_show_the_background_tasks_that_run_after_the_turn() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    let background = |state: &mut State, session: &SessionId, count| {
        deliver(
            state,
            BackendEvent::Update {
                session: session.clone(),
                update: AgentUpdate::RunningBackground(count),
            },
        );
    };
    let (orchestrator, child) = (fixture.orchestrator.clone(), fixture.child.clone());
    background(&mut fixture.state, &child, 2);
    crate::test_support::end_turn(&mut fixture.state, &child);
    background(&mut fixture.state, &orchestrator, 1);
    // The orchestrator's turn ends, then the turn its child's result started.
    crate::test_support::end_turn(&mut fixture.state, &orchestrator);
    crate::test_support::end_turn(&mut fixture.state, &orchestrator);
    assert_eq!(
        fixture.state.app.session_view().unwrap().status,
        Status::Idle
    );

    let mut ui = simulator(view(&fixture.state));
    ui.find("1 background task").unwrap();
    ui.find("2 background tasks").unwrap();
    assert!(ui.find("idle").is_err());
    // A child whose background tasks still run is not done yet.
    ui.find("0 of 1 children done").unwrap();
}

#[test]
fn the_breadcrumb_row_marks_an_orchestrator_and_a_child_that_asks() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    let mut ui = simulator(view(&fixture.state));
    ui.find("orchestrator").unwrap();
    ui.find("running").unwrap();
    assert!(ui.find(CHILD_ASKS_YOU).is_err());
    drop(ui);

    feed(
        &mut fixture.state,
        &fixture.child,
        conversation().pop().unwrap(),
    );
    let mut ui = simulator(view(&fixture.state));
    ui.find(CHILD_ASKS_YOU).unwrap();
    drop(ui);

    // The child itself asks: its row says so with its status, and it is no orchestrator.
    apply(
        &mut fixture.state,
        [crate::app::Message::SelectSession(fixture.child.clone())],
    );
    let mut ui = simulator(view(&fixture.state));
    ui.find("asks you").unwrap();
    assert!(ui.find("orchestrator").is_err());
    assert!(ui.find(CHILD_ASKS_YOU).is_err());
    ui.find("from orchestrator").unwrap();
}

/// The updates of a permission request for reading a file.
fn read_request() -> TranscriptRecord {
    conversation().pop().unwrap()
}

/// Reports `update` for `session`, as its backend would.
fn report(state: &mut State, session: &SessionId, record: TranscriptRecord) {
    feed(state, session, record);
}

/// Clicks the text `label` and returns the messages the click sends.
fn click(state: &State, label: &str) -> Vec<Message> {
    let mut ui = simulator(view(state));
    ui.click(label).unwrap();
    ui.into_messages().collect()
}

#[test]
fn the_breadcrumb_row_counts_the_children_that_are_done() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    let mut ui = simulator(view(&fixture.state));
    ui.find("0 of 1 children done").unwrap();
    assert_eq!(
        shown(&mut ui, "·"),
        2,
        "after the pills and in the wake row"
    );
    drop(ui);

    report(
        &mut fixture.state,
        &fixture.child,
        TranscriptRecord::TurnEnded(StopReason::EndTurn),
    );
    let mut ui = simulator(view(&fixture.state));
    ui.find("1 of 1 children done").unwrap();
    drop(ui);

    // A child that finished before Partitur restarted is idle, and still done.
    crate::test_support::restart(&mut fixture);
    fixture.state.tab = Tab::Session;
    let model = fixture.state.app.session_view().unwrap();
    assert_eq!(model.children[0].status, Status::Idle);
    drop(model);
    let mut ui = simulator(view(&fixture.state));
    ui.find("1 of 1 children done").unwrap();
    drop(ui);

    // A session without children says nothing about them.
    apply(
        &mut fixture.state,
        [crate::app::Message::SelectSession(fixture.child.clone())],
    );
    let mut ui = simulator(view(&fixture.state));
    assert!(ui.find("0 of 0 children done").is_err());
    assert!(
        ui.find(Id::from(format!("child-{}", fixture.child)))
            .is_err()
    );
}

#[test]
fn an_idle_orchestrator_shows_as_running_while_a_child_works() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    report(
        &mut fixture.state,
        &fixture.orchestrator,
        TranscriptRecord::TurnEnded(StopReason::EndTurn),
    );
    let model = fixture.state.app.session_view().unwrap();
    assert_eq!(model.status, Status::Idle);
    assert_eq!(shown_status(&model), Status::Running);
    drop(model);
    // The orchestrator's pill and the child's.
    let mut ui = simulator(view(&fixture.state));
    assert_eq!(shown(&mut ui, "running"), 2);
    assert_eq!(shown(&mut ui, "idle"), 0);
    drop(ui);

    report(
        &mut fixture.state,
        &fixture.child,
        TranscriptRecord::Failed("boom".into()),
    );
    report(
        &mut fixture.state,
        &fixture.orchestrator,
        TranscriptRecord::TurnEnded(StopReason::EndTurn),
    );
    let model = fixture.state.app.session_view().unwrap();
    assert_eq!(shown_status(&model), Status::Idle);
}

#[test]
fn an_orchestrator_that_has_not_run_since_the_start_shows_as_running_while_a_child_works() {
    let mut fixture = orchestrated();
    crate::test_support::end_turn(&mut fixture.state, &fixture.orchestrator);
    // After a restart the orchestrator is idle without having run a turn, as one stored
    // before its status changed loads, and its interrupted child runs again once resumed.
    crate::test_support::restart(&mut fixture);
    fixture.state.app.resume(&fixture.child).unwrap();
    fixture.state.tab = Tab::Session;
    let model = fixture.state.app.session_view().unwrap();

    assert_eq!(model.status, Status::Idle);
    assert!(model.children.iter().any(crate::status_pills::in_turn));
    assert_eq!(shown_status(&model), Status::Running);
}

#[test]
fn the_children_strip_shows_each_child_and_a_click_opens_it() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    let card = Id::from(format!("child-{}", fixture.child));
    let mut ui = simulator(view(&fixture.state));
    ui.find(card.clone()).unwrap();
    ui.find("api").unwrap();
    ui.find("API endpoint").unwrap();
    assert_eq!(
        shown(&mut ui, "running"),
        2,
        "the orchestrator's and the child's"
    );
    // The usage is not known yet.
    assert!(ui.find("18k").is_err());
    drop(ui);

    report(
        &mut fixture.state,
        &fixture.child,
        TranscriptRecord::Usage {
            used: 18_200,
            size: 200_000,
        },
    );
    let mut ui = simulator(view(&fixture.state));
    ui.find("18k").unwrap();
    ui.click(card).unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    assert_eq!(
        messages,
        [crate::app::Message::SelectSession(fixture.child.clone())]
    );

    apply(&mut fixture.state, messages);
    assert_eq!(
        fixture.state.app.current_session(),
        Some(fixture.child.clone())
    );
    assert_eq!(fixture.state.tab, Tab::Session);
}

#[test]
fn a_narrow_card_keeps_its_pill_on_one_line_and_its_usage_inside() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    report(
        &mut fixture.state,
        &fixture.child,
        TranscriptRecord::RunningBackground(1),
    );
    crate::test_support::end_turn(&mut fixture.state, &fixture.child);
    report(
        &mut fixture.state,
        &fixture.child,
        TranscriptRecord::Usage {
            used: 144_000,
            size: 200_000,
        },
    );

    let mut ui = iced_test::Simulator::with_size(
        crate::settings(),
        Size::new(300.0, 800.0),
        view(&fixture.state),
    );
    let card = ui
        .find(Id::from(format!("child-{}", fixture.child)))
        .unwrap()
        .bounds();
    let pill = ui.find("1 background task").unwrap().bounds();
    let usage = ui.find("144k").unwrap().bounds();
    // One line of the pill is 16 pixels high; a wrapped label is taller.
    assert!(pill.height < 20.0, "{pill:?}");
    assert!(
        usage.x + usage.width <= card.x + card.width,
        "{usage:?} {card:?}"
    );
    assert!(pill.x + pill.width <= usage.x, "{pill:?} {usage:?}");
}

#[test]
fn a_cards_title_gets_less_room_the_more_cards_share_a_line() {
    assert_eq!(card_title_budget(1), 60);
    assert_eq!(card_title_budget(2), 28);
    assert_eq!(card_title_budget(3), 10);
    assert!(card_title_budget(1) >= card_title_budget(0));
}

/// The message the finished toggle of `orchestrator`'s strip sends.
fn toggle_finished(orchestrator: &SessionId) -> Message {
    Message::Session(SessionMessage::ToggleFinished(orchestrator.clone()))
}

#[test]
fn a_running_child_keeps_its_card_and_no_toggle_shows() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    let mut ui = simulator(view(&fixture.state));
    ui.find(Id::from(format!("child-{}", fixture.child)))
        .unwrap();
    ui.find("1 running").unwrap();
    assert!(ui.find(show_finished(1).as_str()).is_err());
}

#[test]
fn finished_children_fold_behind_the_toggle_until_it_is_clicked() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    crate::test_support::end_turn(&mut fixture.state, &fixture.child);
    let card = Id::from(format!("child-{}", fixture.child));
    let mut ui = simulator(view(&fixture.state));
    assert!(ui.find(card.clone()).is_err());
    ui.find("1 finished").unwrap();
    ui.click(show_finished(1).as_str()).unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    assert_eq!(messages, [toggle_finished(&fixture.orchestrator)]);

    apply(&mut fixture.state, messages);
    let mut ui = simulator(view(&fixture.state));
    ui.find(card).unwrap();
    ui.find(HIDE_FINISHED).unwrap();
}

#[test]
fn with_every_child_finished_the_summary_stands_alone() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    crate::test_support::end_turn(&mut fixture.state, &fixture.child);
    let mut ui = simulator(view(&fixture.state));
    let summary = ui.find(Id::from(CHILDREN_SUMMARY)).unwrap().bounds();
    let transcript = ui.find(Id::new("transcript")).unwrap().bounds();
    let gap = transcript.y - (summary.y + summary.height);
    assert!(
        (0.0..=TRANSCRIPT_TOP.1 + 1.0).contains(&gap),
        "{summary:?} {transcript:?}"
    );
}

#[test]
fn the_toggle_survives_opening_a_child_and_is_forgotten_with_its_orchestrator() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    crate::test_support::end_turn(&mut fixture.state, &fixture.child);
    apply(
        &mut fixture.state,
        [
            toggle_finished(&fixture.orchestrator),
            crate::app::Message::SelectSession(fixture.child.clone()),
            crate::app::Message::SelectSession(fixture.orchestrator.clone()),
        ],
    );
    fixture.state.tab = Tab::Session;
    let mut ui = simulator(view(&fixture.state));
    ui.find(HIDE_FINISHED).unwrap();
    drop(ui);

    fixture
        .state
        .session
        .forget(std::slice::from_ref(&fixture.orchestrator));
    assert!(
        !fixture
            .state
            .session
            .finished_shown
            .contains(&fixture.orchestrator)
    );
}

#[test]
fn the_bar_has_a_segment_only_for_states_with_children() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    let mut ui = simulator(view(&fixture.state));
    ui.find(Id::from("children-bar-running")).unwrap();
    assert!(ui.find(Id::from("children-bar-finished")).is_err());
    drop(ui);

    crate::test_support::end_turn(&mut fixture.state, &fixture.child);
    let mut ui = simulator(view(&fixture.state));
    ui.find(Id::from("children-bar-finished")).unwrap();
    assert!(ui.find(Id::from("children-bar-running")).is_err());
}

#[test]
fn the_bars_segments_are_as_wide_as_their_share() {
    let mut fixture = crate::test_support::orchestrated_with_children(3);
    fixture.state.tab = Tab::Session;
    crate::test_support::end_turn(&mut fixture.state, &fixture.children[0]);
    let mut ui = simulator(view(&fixture.state));
    ui.find("1 finished · 2 running").unwrap();
    let finished = ui.find(Id::from("children-bar-finished")).unwrap().bounds();
    let running = ui.find(Id::from("children-bar-running")).unwrap().bounds();
    assert!(finished.width > 0.0, "{finished:?}");
    assert!(
        (running.width - 2.0 * finished.width).abs() <= 1.0,
        "{finished:?} {running:?}"
    );
}

#[test]
fn many_cards_scroll_inside_a_capped_area_above_the_transcript() {
    let mut fixture = crate::test_support::orchestrated_with_children(15);
    fixture.state.tab = Tab::Session;
    for child in fixture.children.clone() {
        crate::test_support::end_turn(&mut fixture.state, &child);
    }
    apply(&mut fixture.state, [toggle_finished(&fixture.orchestrator)]);
    let mut ui = iced_test::Simulator::with_size(
        crate::settings(),
        Size::new(1400.0, 900.0),
        view(&fixture.state),
    );
    let card = ui
        .find(Id::from(format!("child-{}", fixture.children[0])))
        .unwrap()
        .bounds();
    let area = ui.find(Id::from("children-cards")).unwrap().bounds();
    let cap = 4.0 * card.height + 3.0 * CARD_GAP + 1.0;
    assert!(area.height <= cap, "{area:?} cap {cap}");
    let transcript = ui.find(Id::new("transcript")).unwrap().bounds();
    assert!(
        transcript.y >= area.y + area.height,
        "{transcript:?} {area:?}"
    );
    // The scrollbar, 10 pixels wide at the area's right edge, keeps clear of the cards.
    let right = ui
        .find(Id::from(format!("child-{}", fixture.children[2])))
        .unwrap()
        .bounds();
    assert!(
        right.x + right.width <= area.x + area.width - 10.0,
        "{right:?} {area:?}"
    );
}

#[test]
fn the_summary_stays_on_one_line_in_a_narrow_window() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    crate::test_support::end_turn(&mut fixture.state, &fixture.child);
    let mut ui = iced_test::Simulator::with_size(
        crate::settings(),
        Size::new(300.0, 800.0),
        view(&fixture.state),
    );
    let summary = ui.find(Id::from(CHILDREN_SUMMARY)).unwrap().bounds();
    let toggle = ui.find(show_finished(1).as_str()).unwrap().bounds();
    assert!(toggle.height < 20.0, "{toggle:?}");
    assert!(
        toggle.x + toggle.width <= summary.x + summary.width,
        "{toggle:?} {summary:?}"
    );
}

#[test]
fn the_prompt_box_of_an_orchestrator_says_what_a_prompt_is_good_for() {
    let mut fixture = orchestrated();
    let placeholder_now = |state: &State| placeholder(&state.app.session_view().unwrap());
    assert_eq!(
        placeholder_now(&fixture.state),
        "Steer the orchestrator… (it keeps going while you type)"
    );

    // An undecided proposal comes first.
    let proposal = ProposalId::new();
    report(
        &mut fixture.state,
        &fixture.orchestrator,
        TranscriptRecord::ChildrenProposed {
            id: proposal.clone(),
            children: vec![ProposedChild {
                suggested: partitur_core::Suggested::default(),
                repository: RepositoryId::try_from("web").unwrap(),
                prompt: "Show the endpoint's data".into(),
                title: "Web page".into(),
                title_source: partitur_core::TitleSource::Given,
                base: None,
            }],
        },
    );
    assert_eq!(
        placeholder_now(&fixture.state),
        "Change the split, or ask the orchestrator…"
    );
    apply(
        &mut fixture.state,
        [session(SessionMessage::Proposal(
            proposal,
            ProposalMessage::Reject,
        ))],
    );
    assert_eq!(fixture.state.error, None);
    assert_eq!(
        placeholder_now(&fixture.state),
        "Steer the orchestrator… (it keeps going while you type)"
    );

    // A child that asks is still in its turn.
    report(&mut fixture.state, &fixture.child, read_request());
    assert_eq!(
        placeholder_now(&fixture.state),
        "Steer the orchestrator… (it keeps going while you type)"
    );

    // A turn that ends as cancelled cancels the request with it.
    report(
        &mut fixture.state,
        &fixture.child,
        TranscriptRecord::TurnEnded(StopReason::Cancelled),
    );
    let title = fixture
        .state
        .app
        .session_view()
        .unwrap()
        .breadcrumb
        .last()
        .cloned()
        .unwrap();
    assert_eq!(placeholder_now(&fixture.state), format!("Ask {title}…"));

    // The child is no orchestrator, whatever its transcript holds.
    apply(
        &mut fixture.state,
        [crate::app::Message::SelectSession(fixture.child.clone())],
    );
    assert_eq!(placeholder_now(&fixture.state), "Ask API endpoint…");
}

#[test]
fn stop_children_is_offered_while_a_child_is_in_a_turn_and_stops_them() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;

    let messages = click(&fixture.state, "Stop children");
    assert_eq!(messages, [session(SessionMessage::StopChildren)]);
    apply(&mut fixture.state, messages);
    assert_eq!(fixture.state.error, None);
    assert_eq!(
        fixture.backend.calls().last(),
        Some(&Call::Cancel {
            session: fixture.child.clone()
        })
    );

    // A child that asks is still in its turn; a child whose turn is over is not.
    report(&mut fixture.state, &fixture.child, read_request());
    let mut ui = simulator(view(&fixture.state));
    ui.find("Stop children").unwrap();
    drop(ui);
    report(
        &mut fixture.state,
        &fixture.child,
        TranscriptRecord::TurnEnded(StopReason::Cancelled),
    );
    let mut ui = simulator(view(&fixture.state));
    assert!(ui.find("Stop children").is_err());
    drop(ui);

    // The child itself has no children to stop.
    apply(
        &mut fixture.state,
        [crate::app::Message::SelectSession(fixture.child.clone())],
    );
    let mut ui = simulator(view(&fixture.state));
    assert!(ui.find("Stop children").is_err());
}

#[test]
fn stopping_children_that_the_backend_refuses_shows_the_error() {
    let mut fixture = orchestrated();
    fixture.backend.fail_next_call();

    apply(&mut fixture.state, [session(SessionMessage::StopChildren)]);

    let error = fixture.state.error.clone().unwrap();
    assert!(error.contains("backend unavailable"), "{error}");
}

#[test]
fn a_decided_proposal_turns_the_transcript_into_a_timeline() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    let orchestrator = fixture.orchestrator.clone();
    let state = &mut fixture.state;

    // The approval and the news of the started child, which woke the orchestrator.
    let mut ui = simulator(view(state));
    ui.find("You approved the split. Started").unwrap();
    ui.find("api.").unwrap();
    assert_eq!(
        shown(&mut ui, "Partitur"),
        2,
        "the wordmark and the wake row"
    );
    ui.find("expand").unwrap();
    assert!(ui.find("Proposed split").is_err());
    ui.find("Waiting for api.").unwrap();
    drop(ui);

    // The wake row expands to the whole prompt.
    let messages = click(state, "expand");
    assert_eq!(messages, [session(SessionMessage::ToggleEntry(1))]);
    apply(state, messages);
    let mut ui = simulator(view(state));
    ui.find("collapse").unwrap();
    drop(ui);
    apply(state, [session(SessionMessage::ToggleEntry(1))]);

    // What the orchestrator's agent does keeps its usual rows.
    for update in [
        TranscriptRecord::AgentThought("one child is enough".into()),
        tool_call(
            "t-1",
            ToolKind::Read,
            "Read notes",
            PathBuf::from("notes.md"),
        ),
        TranscriptRecord::AgentText("Waiting for the **API**.".into()),
        TranscriptRecord::TurnEnded(StopReason::EndTurn),
        TranscriptRecord::UserText("Also write the docs".into()),
    ] {
        report(state, &orchestrator, update);
    }
    let mut ui = simulator(view(state));
    ui.find("thinking").unwrap();
    ui.find("one child is enough").unwrap();
    ui.find("tools").unwrap();
    ui.find("notes.md").unwrap();
    ui.find("end of turn").unwrap();
    // The answer is Markdown from the cache, as in a conversation.
    assert!(ui.find("Waiting for the **API**.").is_err());
    assert!(state.session.markdown.items(&orchestrator, 4).is_some());
    // The user's prompt is the conversation's bubble on the right, under `you`.
    assert!(ui.find("You:").is_err());
    ui.find(Id::new("prompt-bubble")).unwrap();
    let prompt = ui.find("Also write the docs").unwrap().bounds();
    let thinking = ui.find("thinking").unwrap().bounds();
    assert!(prompt.x > thinking.x + 100.0);
    assert_eq!(shown(&mut ui, "you"), 1);
}

#[test]
fn a_shown_drawing_has_its_row_in_the_timeline_and_the_conversation() {
    let draw = || TranscriptRecord::ToolCall {
        id: partitur_core::ToolCallId::new("draw"),
        title: "mcp__partitur__show_svg".into(),
        kind: ToolKind::Other,
        status: ToolStatus::Completed,
        content: Vec::new(),
        locations: Vec::new(),
        raw_input: Some(r#"{"svg":"<svg/>"}"#.into()),
        call_result: None,
        widget: None,
    };
    let opened = [Message::Show(crate::viewer::Shown::Svg("<svg/>".into()))];

    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    let orchestrator = fixture.orchestrator.clone();
    report(&mut fixture.state, &orchestrator, draw());
    assert_eq!(click(&fixture.state, "Drawing"), opened);

    let child = fixture.child.clone();
    fixture.state.app.select_session(child.clone()).unwrap();
    report(&mut fixture.state, &child, draw());
    assert_eq!(click(&fixture.state, "Drawing"), opened);
}

#[test]
fn the_timeline_shows_what_a_prompt_was_sent_with() {
    let root = tempfile::tempdir().unwrap();
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    fixture.store.set_attachment_root(root.path());
    let orchestrator = fixture.orchestrator.clone();
    let dir = fixture.state.app.attachment_dir(&orchestrator).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    image::RgbaImage::from_pixel(4, 2, image::Rgba([0, 0, 200, 255]))
        .save(dir.join("1-s.png.preview.png"))
        .unwrap();
    let state = &mut fixture.state;
    for update in [
        TranscriptRecord::TurnEnded(StopReason::EndTurn),
        TranscriptRecord::UserText(String::new()),
        TranscriptRecord::UserAttachments(vec![
            SentAttachment::Image {
                name: "s.png".into(),
                copy: PathBuf::from("1-s.png"),
                preview: Some(PathBuf::from("1-s.png.preview.png")),
            },
            SentAttachment::File {
                name: "notes.txt".into(),
                path: PathBuf::from("/tmp/notes.txt"),
            },
        ]),
    ] {
        report(state, &orchestrator, update);
    }
    // The preview is decoded off the update loop; its outcome is fed back here.
    let preview = crate::previews::load(dir.join("1-s.png.preview.png"));
    let _task = crate::app::update(state, crate::test_support::first_output(preview));

    let mut ui = simulator(view(state));
    ui.find(Id::new("prompt-bubble")).unwrap();
    ui.find("notes.txt").unwrap();
    // The image shows its preview, not its name.
    assert!(ui.find("s.png").is_err());
    ui.click(Id::new("attachment-0")).unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    assert_eq!(
        messages,
        [Message::Show(crate::viewer::Shown::Image(
            dir.join("1-s.png")
        ))]
    );
}

/// An update that reports `event` at `at` seconds after the epoch.
fn workflow(at: u64, event: SuperpowersV7Event) -> TranscriptRecord {
    TranscriptRecord::Workflow {
        at,
        event: partitur_core::WorkflowEvent::from(event),
    }
}

fn planned_task() -> TranscriptRecord {
    workflow(
        50_000,
        SuperpowersV7Event::RequestPlanApproval {
            path: "docs/plan.md".into(),
            tasks: vec![PlannedTask {
                n: 4,
                title: "Add WorktreeFate to Session".into(),
                files: vec!["src/model/session.rs".into(), "src/ui.rs".into()],
            }],
            checkpoints: Vec::new(),
        },
    )
}

#[test]
fn task_starts_name_the_task_and_its_files() {
    let fixture = fixture([
        planned_task(),
        workflow(
            50_100,
            SuperpowersV7Event::StartTask {
                n: 4,
                note: Some("after the review".into()),
            },
        ),
    ]);
    let mut ui = simulator(view(&fixture.state));

    ui.find("task 4").unwrap();
    ui.find("Add WorktreeFate to Session").unwrap();
    ui.find("src/model/session.rs, src/ui.rs").unwrap();
    ui.find("after the review").unwrap();
}

#[test]
fn a_task_start_of_an_unplanned_task_names_only_the_number() {
    let fixture = fixture([workflow(
        50_100,
        SuperpowersV7Event::StartTask { n: 9, note: None },
    )]);
    let mut ui = simulator(view(&fixture.state));

    ui.find("task 9").unwrap();
    assert!(ui.find("step").is_err());
}

#[test]
fn a_persona_start_names_the_persona_and_what_it_works_on() {
    let fixture = fixture([TranscriptRecord::Workflow {
        at: 50_100,
        event: partitur_core::WorkflowEvent::from(
            partitur_core::workflow::bmad_v6_12::Event::StartWorkflow {
                kind: partitur_core::workflow::bmad_v6_12::WorkflowKind::Build,
                persona: Some("Amelia · dev".into()),
                story: Some("1.2".into()),
                epic: None,
            },
        ),
    }]);
    let mut ui = simulator(view(&fixture.state));

    ui.find("Amelia · dev").unwrap();
    ui.find("build · story 1.2").unwrap();
    assert!(ui.find("step").is_err());
}

#[test]
fn tdd_phases_show_their_pill_and_note() {
    let fixture = fixture([
        workflow(
            50_100,
            SuperpowersV7Event::WriteFailingTest {
                n: 4,
                note: Some("wrote session_archive_test.rs".into()),
            },
        ),
        workflow(
            50_200,
            SuperpowersV7Event::MakeTestPass { n: 4, note: None },
        ),
        workflow(
            50_300,
            SuperpowersV7Event::StartRefactoring { n: 4, note: None },
        ),
    ]);
    let mut ui = simulator(view(&fixture.state));

    assert_eq!(shown(&mut ui, "tdd"), 3);
    ui.find("red").unwrap();
    ui.find("green").unwrap();
    ui.find("refactor").unwrap();
    ui.find("wrote session_archive_test.rs").unwrap();
}

#[test]
fn other_events_become_step_notes() {
    let fixture = fixture([TranscriptRecord::Workflow {
        at: 50_520,
        event: partitur_core::WorkflowEvent::GateClosed {
            module: partitur_core::ModuleId::SuperpowersV7,
            gate: partitur_core::GateKind::new("plan"),
            by: partitur_core::GateCloser::Approve,
            decider: partitur_core::Decider::User,
        },
    }]);
    let mut ui = simulator(view(&fixture.state));

    ui.find("step").unwrap();
    ui.find(format!(
        "Plan approved by you at {}",
        crate::clock::local_time(50_520)
    ))
    .unwrap();
}

#[test]
fn an_orchestrator_timeline_still_draws_workflow_rows() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    let orchestrator = fixture.orchestrator.clone();
    report(
        &mut fixture.state,
        &orchestrator,
        workflow(50_000, SuperpowersV7Event::StartBrainstorming),
    );
    let mut ui = simulator(view(&fixture.state));

    ui.find("step").unwrap();
    ui.find("brainstorming").unwrap();
}

#[test]
fn a_proposal_made_after_a_decision_keeps_its_card_in_the_timeline() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    report(
        &mut fixture.state,
        &fixture.orchestrator,
        TranscriptRecord::ChildrenProposed {
            id: ProposalId::new(),
            children: vec![ProposedChild {
                suggested: partitur_core::Suggested::default(),
                repository: RepositoryId::try_from("web").unwrap(),
                prompt: "Show the endpoint's data".into(),
                title: "Web page".into(),
                title_source: partitur_core::TitleSource::Given,
                base: None,
            }],
        },
    );

    let mut ui = simulator(view(&fixture.state));
    ui.find("You approved the split. Started").unwrap();
    ui.find("Proposed split").unwrap();
    ui.find("1 child session · 1 repo untouched").unwrap();
    ui.find("Show the endpoint's data").unwrap();
    ui.find("Approve split").unwrap();
}

#[test]
fn a_childs_result_is_a_block_that_expands_when_it_is_long() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    let (orchestrator, child) = (fixture.orchestrator.clone(), fixture.child.clone());
    let state = &mut fixture.state;
    report(
        state,
        &orchestrator,
        TranscriptRecord::TurnEnded(StopReason::EndTurn),
    );
    let lines: Vec<String> = (1..=8).map(|line| format!("line {line}")).collect();
    report(state, &child, TranscriptRecord::AgentText(lines.join("\n")));
    report(
        state,
        &child,
        TranscriptRecord::TurnEnded(StopReason::EndTurn),
    );

    let mut ui = simulator(view(state));
    ui.find("reported back:").unwrap();
    ui.find("line 1").unwrap();
    ui.find("line 6").unwrap();
    ui.find("…").unwrap();
    assert!(ui.find("line 7").is_err());
    // The turn was the orchestrator's and ended by itself: nothing to remark.
    assert!(ui.find("turn started by the user").is_err());
    assert!(ui.find("turn ended: cancelled").is_err());
    // The child is done, so nothing is pending.
    assert!(ui.find("Waiting for api.").is_err());
    drop(ui);

    // The wake row before it has its own `expand`; the result's is the last entry's.
    let result = state.app.session_view().unwrap().entries.len() - 1;
    apply(state, [session(SessionMessage::ToggleEntry(result))]);
    let mut ui = simulator(view(state));
    ui.find("line 8").unwrap();
    ui.find("collapse").unwrap();
    assert!(ui.find("…").is_err());
}

#[test]
fn a_childs_result_says_how_its_turn_went_differently() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    let (orchestrator, child) = (fixture.orchestrator.clone(), fixture.child.clone());
    let state = &mut fixture.state;
    report(
        state,
        &orchestrator,
        TranscriptRecord::TurnEnded(StopReason::EndTurn),
    );
    report(
        state,
        &child,
        TranscriptRecord::AgentText("half done".into()),
    );
    report(
        state,
        &child,
        TranscriptRecord::TurnEnded(StopReason::Cancelled),
    );

    let mut ui = simulator(view(state));
    ui.find("reported back:").unwrap();
    ui.find("turn ended: cancelled").unwrap();
    ui.find("half done").unwrap();
    // A short message has nothing to expand: the only control is the wake row's.
    assert_eq!(shown(&mut ui, "expand"), 1);
}

#[test]
fn a_prompt_the_orchestrator_sent_a_child_names_the_child_and_opens_it() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    let (orchestrator, child) = (fixture.orchestrator.clone(), fixture.child.clone());
    let state = &mut fixture.state;
    let long = format!("Also add tests\nfor {}", "every route ".repeat(10));
    deliver_tool(
        state,
        orchestrator,
        OrchestratorTool::SendToChild {
            child: child.clone(),
            prompt: long,
            decision: None,
        },
    );
    assert_eq!(state.error, None);

    let mut ui = simulator(view(state));
    ui.find("prompted").unwrap();
    // The child's card and the row both name its repository.
    assert_eq!(shown(&mut ui, "api"), 2);
    // The prompt on one line, as far as the row's budget reaches.
    ui.find("Also add tests for every route every route every route every route every…")
        .unwrap();
    ui.click("open").unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    assert_eq!(
        messages,
        [crate::app::Message::SelectSession(child.clone())]
    );

    apply(state, messages);
    assert_eq!(state.app.current_session(), Some(child));
}

#[test]
fn a_decision_the_orchestrator_sent_a_child_is_named_in_its_row() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    let (orchestrator, child) = (fixture.orchestrator.clone(), fixture.child.clone());
    let state = &mut fixture.state;
    let dots = shown(&mut simulator(view(state)), "·");
    report(
        state,
        &orchestrator,
        TranscriptRecord::ChildPrompted {
            child: child.clone(),
            prompt: String::new(),
            decision: Some(GateDecision::Approve),
        },
    );

    let mut ui = simulator(view(state));
    ui.find("prompted").unwrap();
    ui.find("approved").unwrap();
    assert!(ui.find("changes requested").is_err());
    // An approval without a prompt of its own has only the dot before the decision.
    assert_eq!(shown(&mut ui, "·"), dots + 1);
    ui.click("open").unwrap();
    assert_eq!(
        ui.into_messages().collect::<Vec<_>>(),
        [crate::app::Message::SelectSession(child.clone())]
    );

    report(
        state,
        &orchestrator,
        TranscriptRecord::ChildPrompted {
            child: child.clone(),
            prompt: "Split the route".into(),
            decision: Some(GateDecision::Changes),
        },
    );

    let mut ui = simulator(view(state));
    ui.find("changes requested").unwrap();
    ui.find("Split the route").unwrap();
    assert_eq!(shown(&mut ui, "·"), dots + 3);
}

#[test]
fn the_last_row_tells_which_children_work_and_which_ask() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    let child = fixture.child.clone();
    let state = &mut fixture.state;
    let mut ui = simulator(view(state));
    ui.find("Waiting for api.").unwrap();
    assert!(ui.find("asks you.").is_err());
    drop(ui);

    report(state, &child, read_request());
    let mut ui = simulator(view(state));
    assert!(ui.find("Waiting for api.").is_err());
    ui.find("asks you.").unwrap();
    // The card, and the name before `asks you.`.
    assert_eq!(shown(&mut ui, "api"), 2);
    drop(ui);

    // The request outlasts a turn that ends normally, so the child still asks.
    report(
        state,
        &child,
        TranscriptRecord::TurnEnded(StopReason::EndTurn),
    );
    let mut ui = simulator(view(state));
    assert!(ui.find("Waiting for api.").is_err());
    ui.find("asks you.").unwrap();
    drop(ui);

    // A turn that ends as cancelled cancels the request with it.
    report(
        state,
        &child,
        TranscriptRecord::TurnEnded(StopReason::Cancelled),
    );
    let mut ui = simulator(view(state));
    assert!(ui.find("Waiting for api.").is_err());
    assert!(ui.find("asks you.").is_err());
    // The child is finished, so its card folds away.
    assert_eq!(shown(&mut ui, "api"), 0);
    ui.find("1 finished").unwrap();
}

#[test]
fn a_child_at_its_gate_is_named_among_the_children_the_orchestrator_waits_for() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    let child = fixture.child.clone();
    crate::test_support::end_at_the_design(&mut fixture.state, &child);

    {
        let mut ui = simulator(view(&fixture.state));
        ui.find("Waiting for api.").unwrap();
        assert!(ui.find("asks you.").is_err());
        assert!(ui.find(CHILD_ASKS_YOU).is_err());
        // The child's card.
        ui.find(badge::WAITS_FOR_ORCHESTRATOR).unwrap();
        assert!(ui.find("asks you").is_err());
    }

    fixture.state.app.select_session(child).unwrap();
    let mut ui = simulator(view(&fixture.state));
    ui.find(badge::WAITS_FOR_ORCHESTRATOR).unwrap();
    assert!(ui.find("asks you").is_err());
}

#[test]
fn a_click_on_a_pickers_chevron_opens_its_menu() {
    let fixture = fixture(Vec::new());
    let mut ui = simulator(view(&fixture.state));
    let picker = ui.find(Id::new(MODEL)).unwrap().bounds();
    let moved = |position| iced::Event::Mouse(mouse::Event::CursorMoved { position });

    // The chevron lies over the picker's right end.
    let chevron = Point::new(picker.x + picker.width - 4.0, picker.center_y());
    ui.point_at(chevron);
    let _ = ui.simulate(iced_test::simulator::click());
    // The row sits at the window's bottom, so the menu opens upwards: its last entry,
    // the second model, ends where the picker begins.
    let last_entry = Point::new(picker.x + 8.0, picker.y - 4.0);
    ui.point_at(last_entry);
    let _ = ui.simulate(std::iter::once(moved(last_entry)).chain(iced_test::simulator::click()));

    let messages: Vec<Message> = ui.into_messages().collect();
    // Opening the menu says so, which keeps Escape from stopping the turn.
    assert_eq!(
        messages,
        [
            Message::Picker(true),
            session(SessionMessage::SetModel(ConfigValueId::new("opus")))
        ]
    );
}

#[test]
fn a_clicked_link_is_opened_in_the_background() {
    let mut fixture = fixture(Vec::new());
    let task = update(
        &mut fixture.state,
        session(SessionMessage::LinkClicked("https://example.com".into())),
    );
    assert!(task.units() > 0);
    assert_eq!(fixture.state.error, None);
}

#[test]
fn a_clicked_path_uses_the_file_opener_and_a_url_the_link_opener() {
    let global =
        crate::test_support::global_openers("partitur-no-such-link", "partitur-no-such-file");
    let mut fixture = crate::test_support::plain_with(MemoryStore::new(), global);
    let cwd = fixture.state.app.session_view().unwrap().cwd.clone();
    let click = |state: &mut State, target: &str| {
        update(state, session(SessionMessage::LinkClicked(target.into())))
    };

    // A path is opened once the files port said which of its places holds it.
    let _task = click(&mut fixture.state, "src/a.rs:3");
    let messages = crate::test_support::answer_files(&mut fixture.state, &fixture.files);
    let [Message::Error(error)] = messages.as_slice() else {
        panic!("the file opener cannot start: {messages:?}");
    };
    let path = cwd.join("src/a.rs");
    assert!(
        error.starts_with(&format!(
            "cannot open {} with partitur-no-such-file: ",
            path.display()
        )),
        "{error}"
    );

    let Message::Error(error) =
        crate::test_support::first_output(click(&mut fixture.state, "https://x.com"))
    else {
        panic!("the link opener cannot start");
    };
    assert!(
        error.starts_with("cannot open https://x.com with partitur-no-such-link: "),
        "{error}"
    );

    assert_eq!(click(&mut fixture.state, "#top").units(), 0);
    assert_eq!(fixture.state.error, None);
}

#[test]
fn a_link_clicked_without_a_current_session_opens_nothing() {
    let mut fixture = fixture(Vec::new());
    fixture
        .state
        .app
        .delete(fixture.session.clone(), &[])
        .unwrap();
    let task = update(
        &mut fixture.state,
        session(SessionMessage::LinkClicked("https://example.com".into())),
    );
    assert_eq!(task.units(), 0);
    assert_eq!(
        fixture.state.error.as_deref(),
        Some(AppError::NoCurrentSession.to_string().as_str())
    );
}

/// The text an archived session's banner shows for the current session of `state`.
fn banner_text(state: &State) -> String {
    let mark = state.app.session_view().unwrap().archived.unwrap();
    format!("Archived {}", partitur_core::day_month(mark.at))
}

#[test]
fn an_archived_session_shows_the_banner_and_no_composer() {
    let mut fixture = fixture(conversation());
    fixture.state.app.archive(fixture.session.clone()).unwrap();

    let banner = banner_text(&fixture.state);
    let mut ui = simulator(view(&fixture.state));

    ui.find(banner.as_str()).unwrap();
    ui.find(Id::new("banner-restore")).unwrap();
    ui.find("Explain the build").unwrap();
    assert!(ui.find(Id::new(PROMPT)).is_err());
}

#[test]
fn a_live_session_shows_no_banner() {
    let fixture = fixture(conversation());
    let mut ui = simulator(view(&fixture.state));

    assert!(ui.find(Id::new("banner-restore")).is_err());
    ui.find(Id::new(PROMPT)).unwrap();
}

#[test]
fn restore_from_the_banner_brings_the_composer_back() {
    let mut fixture = fixture(conversation());
    fixture.state.app.archive(fixture.session.clone()).unwrap();

    let mut ui = simulator(view(&fixture.state));
    ui.click(Id::new("banner-restore")).unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    assert_eq!(
        messages,
        [Message::Projects(
            crate::projects_view::ProjectsMessage::Restore(fixture.session.clone())
        )]
    );
    apply(&mut fixture.state, messages);

    assert_eq!(fixture.state.error, None);
    let mut ui = simulator(view(&fixture.state));
    ui.find(Id::new(PROMPT)).unwrap();
    assert!(ui.find(Id::new("banner-restore")).is_err());
}

/// The child's request to edit `src/x.rs`, offering `Allow` and `Reject`.
fn child_edit_request() -> TranscriptRecord {
    TranscriptRecord::PermissionRequested {
        id: PermissionId(1),
        tool_call_id: ToolCallId::new("t-edit"),
        title: "Edit src/x.rs".into(),
        kind: ToolKind::Edit,
        options: vec![
            PermissionOption {
                id: PermissionOptionId::new("allow"),
                name: "Allow".into(),
                kind: PermissionKind::AllowOnce,
            },
            PermissionOption {
                id: PermissionOptionId::new("reject"),
                name: "Reject".into(),
                kind: PermissionKind::RejectOnce,
            },
        ],
        name: None,
        locations: vec![PathBuf::from("src/x.rs")],
        partitur_tool: false,
        command: None,
    }
}

const CHILD_ASKS: &str = "api asks to Edit src/x.rs";

#[test]
fn a_childs_permission_request_is_answered_in_its_orchestrators_session() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    let child = fixture.child.clone();
    let links = shown(&mut simulator(view(&fixture.state)), "open");
    feed(&mut fixture.state, &child, child_edit_request());

    let mut ui = simulator(view(&fixture.state));
    ui.find(CHILD_ASKS).unwrap();
    ui.find("Reject").unwrap();
    assert_eq!(shown(&mut ui, "open"), links + 1);
    // The child still asks the user.
    ui.find("asks you.").unwrap();
    ui.find(CHILD_ASKS_YOU).unwrap();
    ui.click("Allow").unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    assert_eq!(
        messages,
        [session(SessionMessage::AnswerChildPermission(
            child.clone(),
            PermissionId(1),
            Some(PermissionOptionId::new("allow"))
        ))]
    );
    apply(&mut fixture.state, messages);

    assert_eq!(
        fixture.backend.calls().last(),
        Some(&Call::RespondPermission {
            session: child.clone(),
            permission: PermissionId(1),
            answer: PermissionAnswer::Chosen(PermissionOptionId::new("allow")),
        })
    );
    assert_eq!(fixture.state.error, None);
    let mut ui = simulator(view(&fixture.state));
    assert!(ui.find(CHILD_ASKS).is_err());
    assert_eq!(shown(&mut ui, "open"), links);
}

#[test]
fn a_childs_card_opens_the_child() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    let child = fixture.child.clone();
    // Without other links, the card's is the only one.
    assert_eq!(shown(&mut simulator(view(&fixture.state)), "open"), 0);
    feed(&mut fixture.state, &child, child_edit_request());

    let mut ui = simulator(view(&fixture.state));
    ui.click("open").unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    assert_eq!(messages, [crate::app::Message::SelectSession(child)]);
}

#[test]
fn a_childs_card_leaves_once_the_child_answers_it() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    let orchestrator = fixture.orchestrator.clone();
    let child = fixture.child.clone();
    feed(&mut fixture.state, &child, child_edit_request());
    simulator(view(&fixture.state)).find(CHILD_ASKS).unwrap();

    fixture.state.app.select_session(child).unwrap();
    apply(
        &mut fixture.state,
        [session(SessionMessage::AnswerPermission(
            PermissionId(1),
            Some(PermissionOptionId::new("reject")),
        ))],
    );
    fixture.state.app.select_session(orchestrator).unwrap();

    let mut ui = simulator(view(&fixture.state));
    assert!(ui.find(CHILD_ASKS).is_err());
    ui.find("Waiting for api.").unwrap();
}

/// How many times the rows of a transcript were built for the Session tab of `state`.
fn builds(state: &State) -> usize {
    state.session.rows.builds()
}

/// A second session in the project of `fixture`, created by the backend and fed `updates`.
fn second_session(
    fixture: &mut Fixture,
    updates: impl IntoIterator<Item = TranscriptRecord>,
) -> SessionId {
    let project = fixture.state.app.tree().projects[0].id.clone();
    let other = fixture
        .state
        .app
        .new_session(project, Scope::Project)
        .unwrap();
    let request = fixture
        .backend
        .calls()
        .last()
        .and_then(Call::as_new_session)
        .map(|(request, ..)| request)
        .unwrap();
    let created = BackendEvent::SessionCreated {
        request,
        session: other.clone(),
        backend_session: BackendSessionId::new("b-2"),
        config: config(),
    };
    apply(&mut fixture.state, [Message::Backend(created)]);
    for record in updates {
        feed(&mut fixture.state, &other, record);
    }
    other
}

/// The revision of the current session's transcript in `state`.
fn revision(state: &State) -> u64 {
    state.app.session_view().unwrap().revision
}

/// Asserts that the rows the Session tab of `state` keeps are those of the current session's
/// transcript as it is now.
fn assert_rows_kept_are_fresh(state: &State) {
    let model = state.app.session_view().unwrap();
    assert_eq!(
        state.session.rows.kept(),
        Some(entries::rows(&model).as_slice())
    );
}

#[test]
fn rows_are_not_rebuilt_for_unrelated_messages() {
    let mut fixture = fixture(conversation());
    simulator(view(&fixture.state))
        .find("Explain the build")
        .unwrap();
    let built = builds(&fixture.state);
    assert!(built > 0);

    apply(
        &mut fixture.state,
        [
            Message::Tick,
            Message::SystemTheme(iced::theme::Mode::Dark),
            session(SessionMessage::Prompt(text_editor::Action::Edit(
                text_editor::Edit::Insert('x'),
            ))),
            session(SessionMessage::ToggleEntry(2)),
            session(SessionMessage::ToggleTools(3)),
            scrolled_to(0.0),
            session(SessionMessage::Measured(
                fixture.session.clone(),
                RowKey::Conversation(0),
                40.0,
            )),
            session(SessionMessage::Selecting(true)),
            session(SessionMessage::Selecting(false)),
            Message::SelectTab(Tab::Projects),
            Message::SelectTab(Tab::Session),
        ],
    );

    let mut ui = simulator(view(&fixture.state));
    ui.find("Explain the build").unwrap();
    assert_eq!(builds(&fixture.state), built);
}

#[test]
fn rows_are_built_again_once_when_the_transcript_changes() {
    let mut fixture = fixture(conversation());
    let built = builds(&fixture.state);
    let current = fixture.session.clone();

    report(
        &mut fixture.state,
        &current,
        TranscriptRecord::UserText("one more question".into()),
    );

    assert_rows_kept_are_fresh(&fixture.state);
    let mut ui = simulator(view(&fixture.state));
    ui.find("one more question").unwrap();
    // The window, the widgets and the view share the rows built for the change.
    assert_eq!(builds(&fixture.state), built + 1);
}

#[test]
fn rows_are_built_again_when_an_entry_changes_in_place() {
    let api = RepositoryId::try_from("api").unwrap();
    let proposal = ProposalId::new();
    // Two repositories make the project session an orchestrator, whose proposal is a split.
    let dir = temp_dir();
    for name in ["api", "web"] {
        std::fs::create_dir_all(dir.path().join(name).join(".git")).unwrap();
    }
    let (backends, default) = single_claude();
    let mut fixture = fixture_in(
        dir,
        backends,
        default,
        [TranscriptRecord::ChildrenProposed {
            id: proposal.clone(),
            children: vec![ProposedChild {
                suggested: partitur_core::Suggested::default(),
                repository: api,
                prompt: "Add the endpoint".into(),
                title: "Endpoint".into(),
                title_source: partitur_core::TitleSource::Given,
                base: None,
            }],
        }],
    );
    let entries = fixture.state.app.session_view().unwrap().entries.len();
    let current = fixture.session.clone();

    // The decision changes the proposal's entry, so the timeline starts there.
    report(
        &mut fixture.state,
        &current,
        TranscriptRecord::ProposalDecided {
            id: proposal,
            decision: Decision::Rejected { note: None },
        },
    );

    let model = fixture.state.app.session_view().unwrap();
    assert_eq!(model.entries.len(), entries);
    assert_rows_kept_are_fresh(&fixture.state);
    assert!(matches!(
        fixture.state.session.rows.kept().unwrap()[0].key,
        RowKey::Timeline(0)
    ));
    simulator(view(&fixture.state))
        .find("You rejected the split.")
        .unwrap();
}

#[test]
fn rows_are_built_again_for_another_session_at_the_same_revision() {
    let read = |id: &str| tool_call(id, ToolKind::Read, "Read a file", PathBuf::from("a.rs"));
    // As many updates each, but drawn as two rows and as one.
    let mut fixture = fixture([
        TranscriptRecord::UserText("the first session".into()),
        read("t-1"),
    ]);
    let other = second_session(&mut fixture, [read("t-2"), read("t-3")]);
    apply(
        &mut fixture.state,
        [crate::app::Message::SelectSession(fixture.session.clone())],
    );
    let first = revision(&fixture.state);
    simulator(view(&fixture.state))
        .find("the first session")
        .unwrap();

    apply(
        &mut fixture.state,
        [crate::app::Message::SelectSession(other)],
    );
    fixture.state.tab = Tab::Session;

    assert_eq!(revision(&fixture.state), first);
    assert_rows_kept_are_fresh(&fixture.state);
    assert_eq!(fixture.state.session.rows.kept().unwrap().len(), 1);
    let mut ui = simulator(view(&fixture.state));
    assert!(ui.find("the first session").is_err());
}

#[test]
fn rows_are_built_again_once_a_child_asks_for_permission() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    let child = fixture.child.clone();
    let before = revision(&fixture.state);
    assert!(simulator(view(&fixture.state)).find(CHILD_ASKS).is_err());

    feed(&mut fixture.state, &child, child_edit_request());

    // The orchestrator's own transcript stays as it was.
    assert_eq!(revision(&fixture.state), before);
    assert_rows_kept_are_fresh(&fixture.state);
    simulator(view(&fixture.state)).find(CHILD_ASKS).unwrap();
}

#[test]
fn rows_are_built_again_once_no_child_is_in_a_turn() {
    let mut fixture = orchestrated();
    fixture.state.tab = Tab::Session;
    let child = fixture.child.clone();
    let before = revision(&fixture.state);
    simulator(view(&fixture.state))
        .find("Waiting for api.")
        .unwrap();

    deliver(
        &mut fixture.state,
        BackendEvent::Update {
            session: child,
            update: AgentUpdate::Failed("the agent crashed".into()),
        },
    );

    // The orchestrator's own transcript stays as it was, and the row of what is pending
    // goes.
    assert_eq!(revision(&fixture.state), before);
    assert_rows_kept_are_fresh(&fixture.state);
    let kept = fixture.state.session.rows.kept().unwrap();
    assert!(kept.iter().all(|row| row.key != RowKey::Pending));
    assert!(
        simulator(view(&fixture.state))
            .find("Waiting for api.")
            .is_err()
    );
}

#[test]
fn rows_of_a_forgotten_session_are_built_anew() {
    let mut fixture = fixture(conversation());
    let built = builds(&fixture.state);

    fixture.state.session.forget(&[fixture.session.clone()]);
    apply(&mut fixture.state, [Message::Tick]);

    assert_eq!(builds(&fixture.state), built + 1);
}

/// A state over `store` whose current session, stored with the prompt `Build it`, was
/// selected after a restart and has not loaded yet; `corrupt` makes its load fail.
fn restarted_and_selected(dir: &TempDir, store: &MemoryStore, corrupt: bool) -> (State, SessionId) {
    let files = partitur_core::testing::MemoryFiles::on_disk().with_settings_from(store.clone());
    let load = |store: &MemoryStore| {
        let (backends, default) = single_claude();
        partitur_core::App::load(
            Box::new(RecordingBackend::new()),
            Box::new(store.clone()),
            Box::new(store.clone()),
            Box::new(MemoryGit::new()),
            Box::new(files.clone()),
            backends,
            default,
            partitur_core::GlobalSettings::default(),
            Box::new(partitur_core::testing::FixedClock::default()),
        )
        .unwrap()
    };
    let mut app = load(store);
    let project = partitur_core::testing::open_project(&mut app, &files, dir.path()).unwrap();
    let session = app.new_session(project, Scope::Project).unwrap();
    app.submit_prompt("Build it").unwrap();
    drop(app);
    let mut app = load(store);
    store.set_corrupt_updates(corrupt);
    app.select_session(session.clone()).unwrap();
    let mut state = crate::test_support::booted(app);
    state.tab = Tab::Session;
    (state, session)
}

#[test]
fn loading_line_shows_until_loaded() {
    let dir = temp_dir();
    let store = MemoryStore::new();
    let (mut state, _) = restarted_and_selected(&dir, &store, false);

    for mode in [iced::theme::Mode::Light, iced::theme::Mode::Dark] {
        let _task = update(&mut state, Message::SystemTheme(mode));
        let mut ui = simulator(view(&state));
        assert_eq!(shown(&mut ui, LOADING), 1);
        assert_eq!(shown(&mut ui, "Build it"), 0);
    }

    crate::test_support::settle_store(&mut state, &store);

    let mut ui = simulator(view(&state));
    assert_eq!(shown(&mut ui, LOADING), 0);
    assert_eq!(shown(&mut ui, "Build it"), 1);
}

#[test]
fn a_history_that_cannot_be_read_says_so_until_selecting_again_reads_it() {
    let dir = temp_dir();
    let store = MemoryStore::new();
    let (mut state, session) = restarted_and_selected(&dir, &store, true);
    crate::test_support::settle_store(&mut state, &store);
    store.set_corrupt_updates(false);

    for mode in [iced::theme::Mode::Light, iced::theme::Mode::Dark] {
        let _task = update(&mut state, Message::SystemTheme(mode));
        let mut ui = simulator(view(&state));
        assert_eq!(shown(&mut ui, LOAD_FAILED), 1);
        // The session itself still shows: its header and its composer.
        assert_eq!(shown(&mut ui, "untitled"), 1);
        assert_eq!(shown(&mut ui, "newline"), 1);
        assert_eq!(shown(&mut ui, "Build it"), 0);
    }
    assert!(
        state
            .error
            .as_ref()
            .unwrap()
            .contains("simulated corruption")
    );

    let _task = crate::projects_view::select(&mut state, session);
    crate::test_support::settle_store(&mut state, &store);

    let mut ui = simulator(view(&state));
    assert_eq!(shown(&mut ui, LOAD_FAILED), 0);
    assert_eq!(shown(&mut ui, "Build it"), 1);
}

#[test]
fn a_permission_whose_paths_are_being_checked_cannot_be_allowed_yet() {
    for mode in [iced::theme::Mode::Light, iced::theme::Mode::Dark] {
        let crate::test_support::Orchestrated {
            mut state,
            orchestrator,
            backend,
            files,
            ..
        } = orchestrated();
        state.mode = mode;
        state.tab = Tab::Session;
        let cwd = state.app.session_view().unwrap().cwd.clone();
        let request = TranscriptRecord::PermissionRequested {
            id: PermissionId(1),
            tool_call_id: ToolCallId::new("t-9"),
            title: "Read main.rs".into(),
            kind: ToolKind::Read,
            options: vec![
                PermissionOption {
                    id: PermissionOptionId::new("allow"),
                    name: "Allow once".into(),
                    kind: PermissionKind::AllowOnce,
                },
                PermissionOption {
                    id: PermissionOptionId::new("reject"),
                    name: "Reject".into(),
                    kind: PermissionKind::RejectOnce,
                },
            ],
            name: None,
            locations: vec![on_disk(&cwd).join("api/main.rs")],
            partitur_tool: false,
            command: None,
        };
        feed(&mut state, &orchestrator, request);

        let mut ui = simulator(view(&state));
        ui.find("checking paths…").unwrap();
        ui.click("Allow once").unwrap();
        let pressed: Vec<Message> = ui.into_messages().collect();
        assert!(
            !pressed.iter().any(|message| matches!(
                message,
                Message::Session(SessionMessage::AnswerPermission(..))
            )),
            "{mode:?}: {pressed:?}"
        );
        let mut ui = simulator(view(&state));
        ui.click("Reject").unwrap();
        assert!(ui.into_messages().any(|message| message
            == session(SessionMessage::AnswerPermission(
                PermissionId(1),
                Some(PermissionOptionId::new("reject"))
            ))));

        // Once checked, the request waits for the user and can be allowed.
        crate::test_support::settle_files(&mut state, &files);
        let mut ui = simulator(view(&state));
        assert!(ui.find("checking paths…").is_err(), "{mode:?}");
        ui.click("Allow once").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        apply(&mut state, messages);
        assert_eq!(
            backend.calls().last(),
            Some(&Call::RespondPermission {
                session: orchestrator.clone(),
                permission: PermissionId(1),
                answer: PermissionAnswer::Chosen(PermissionOptionId::new("allow")),
            })
        );
    }
}

#[test]
fn a_command_being_checked_cannot_be_allowed_yet() {
    for mode in [iced::theme::Mode::Light, iced::theme::Mode::Dark] {
        let crate::test_support::Orchestrated {
            mut state,
            orchestrator,
            backend,
            ..
        } = crate::test_support::orchestrated_checking_commands();
        state.mode = mode;
        state.tab = Tab::Session;
        let request = TranscriptRecord::PermissionRequested {
            id: PermissionId(1),
            tool_call_id: ToolCallId::new("t-9"),
            title: "Run cargo test".into(),
            kind: ToolKind::Execute,
            options: vec![
                PermissionOption {
                    id: PermissionOptionId::new("allow"),
                    name: "Allow once".into(),
                    kind: PermissionKind::AllowOnce,
                },
                PermissionOption {
                    id: PermissionOptionId::new("reject"),
                    name: "Reject".into(),
                    kind: PermissionKind::RejectOnce,
                },
            ],
            name: None,
            locations: Vec::new(),
            partitur_tool: false,
            command: Some("cargo test".into()),
        };
        feed(&mut state, &orchestrator, request);

        let mut ui = simulator(view(&state));
        ui.find("checking command…").unwrap();
        assert!(ui.find("checking paths…").is_err(), "{mode:?}");
        ui.click("Allow once").unwrap();
        let pressed: Vec<Message> = ui.into_messages().collect();
        assert!(
            !pressed.iter().any(|message| matches!(
                message,
                Message::Session(SessionMessage::AnswerPermission(..))
            )),
            "{mode:?}: {pressed:?}"
        );

        // Rejecting still answers, and settles the check.
        let mut ui = simulator(view(&state));
        ui.click("Reject").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        apply(&mut state, messages);
        assert_eq!(
            backend
                .calls()
                .iter()
                .filter(|call| matches!(
                    call,
                    Call::RespondPermission { session, permission, answer }
                        if session == &orchestrator
                            && *permission == PermissionId(1)
                            && answer == &PermissionAnswer::Chosen(PermissionOptionId::new("reject"))
                ))
                .count(),
            1,
            "{mode:?}"
        );
        let mut ui = simulator(view(&state));
        assert!(ui.find("checking command…").is_err(), "{mode:?}");
    }
}

#[test]
fn the_check_tick_runs_only_while_a_check_is_pending() {
    let crate::test_support::Orchestrated {
        mut state,
        orchestrator,
        files,
        ..
    } = crate::test_support::orchestrated_checking_commands();
    let idle = crate::app::subscription(&state);
    assert!(!state.app.checks_pending());
    feed(
        &mut state,
        &orchestrator,
        TranscriptRecord::PermissionRequested {
            id: PermissionId(1),
            tool_call_id: ToolCallId::new("t-9"),
            title: "Run cargo test".into(),
            kind: ToolKind::Execute,
            options: vec![PermissionOption {
                id: PermissionOptionId::new("reject"),
                name: "Reject".into(),
                kind: PermissionKind::RejectOnce,
            }],
            name: None,
            locations: Vec::new(),
            partitur_tool: false,
            command: Some("cargo test".into()),
        },
    );
    settle_files(&mut state, &files);
    assert!(state.app.checks_pending());
    let checking = crate::app::subscription(&state);
    assert_eq!(
        iced::advanced::subscription::into_recipes(checking).len(),
        iced::advanced::subscription::into_recipes(idle).len() + 1
    );
    apply(
        &mut state,
        vec![session(SessionMessage::AnswerPermission(
            PermissionId(1),
            Some(PermissionOptionId::new("reject")),
        ))],
    );
    // The checker's cancelled turn has not ended yet, so the clock still matters: the tick
    // stops only once core says nothing waits, which its own tests cover.
}

#[test]
fn sending_gives_the_prompt_the_focus_again() {
    let mut fixture = fixture(Vec::new());
    apply(
        &mut fixture.state,
        "Run it".chars().map(|c| {
            session(SessionMessage::Prompt(text_editor::Action::Edit(
                text_editor::Edit::Insert(c),
            )))
        }),
    );

    let task = super::update(&mut fixture.state, SessionMessage::Submit);

    assert_eq!(fixture.state.error, None);
    assert_eq!(composer_of(&fixture.state).prompt.text().trim(), "");
    // The transcript snaps to its end and the box takes the focus.
    assert_eq!(task.units(), 2);
}

/// A fixture whose session sent the prompts `first` and then `second`, its turn over.
fn two_sent_prompts() -> Fixture {
    fixture([
        TranscriptRecord::UserText("first".into()),
        TranscriptRecord::AgentText("One.".into()),
        TranscriptRecord::UserText("second".into()),
        TranscriptRecord::AgentText("Two.".into()),
    ])
}

fn recall(step: RecallStep) -> Message {
    session(SessionMessage::Recall(step))
}

#[test]
fn up_fills_in_the_last_prompt_and_an_edit_ends_the_recall() {
    let mut fixture = two_sent_prompts();

    apply(&mut fixture.state, [recall(RecallStep::Older)]);
    assert_eq!(
        composer_of(&fixture.state).prompt.text().trim_end(),
        "second"
    );
    apply(&mut fixture.state, [recall(RecallStep::Older)]);
    assert_eq!(
        composer_of(&fixture.state).prompt.text().trim_end(),
        "first"
    );
    apply(&mut fixture.state, [recall(RecallStep::Older)]);
    assert_eq!(
        composer_of(&fixture.state).prompt.text().trim_end(),
        "first"
    );
    apply(&mut fixture.state, [recall(RecallStep::Newer)]);
    assert_eq!(
        composer_of(&fixture.state).prompt.text().trim_end(),
        "second"
    );
    assert!(fixture.state.session.recall.is_some());

    apply(
        &mut fixture.state,
        [session(SessionMessage::Prompt(text_editor::Action::Edit(
            text_editor::Edit::Insert('!'),
        )))],
    );
    assert_eq!(fixture.state.session.recall, None);
    assert_eq!(
        composer_of(&fixture.state).prompt.text().trim_end(),
        "second!"
    );
}

#[test]
fn moving_the_cursor_keeps_the_recall() {
    let mut fixture = two_sent_prompts();
    apply(&mut fixture.state, [recall(RecallStep::Older)]);

    apply(
        &mut fixture.state,
        [session(SessionMessage::Prompt(text_editor::Action::Move(
            text_editor::Motion::Home,
        )))],
    );

    assert!(fixture.state.session.recall.is_some());
}

#[test]
fn down_past_the_newest_empties_the_prompt() {
    let mut fixture = two_sent_prompts();
    apply(&mut fixture.state, [recall(RecallStep::Older)]);

    apply(&mut fixture.state, [recall(RecallStep::Newer)]);

    assert_eq!(composer_of(&fixture.state).prompt.text().trim_end(), "");
    assert_eq!(fixture.state.session.recall, None);
}

#[test]
fn up_with_no_history_leaves_the_prompt_empty() {
    let mut fixture = fixture(Vec::new());

    apply(&mut fixture.state, [recall(RecallStep::Older)]);

    assert_eq!(composer_of(&fixture.state).prompt.text().trim_end(), "");
    assert_eq!(fixture.state.session.recall, None);
}

#[test]
fn up_in_the_empty_prompt_box_recalls_through_the_window() {
    let mut fixture = two_sent_prompts();
    let mut ui = simulator(view(&fixture.state));
    ui.click(Id::new(PROMPT)).unwrap();
    let _ = ui.tap_key(key::Named::ArrowUp);
    let messages: Vec<Message> = ui.into_messages().collect();
    assert!(
        messages.contains(&recall(RecallStep::Older)),
        "{messages:?}"
    );
    apply(&mut fixture.state, messages);
    assert_eq!(
        composer_of(&fixture.state).prompt.text().trim_end(),
        "second"
    );
}

#[test]
fn sending_a_recalled_prompt_ends_the_recall() {
    let mut fixture = two_sent_prompts();
    apply(
        &mut fixture.state,
        [recall(RecallStep::Older), recall(RecallStep::Older)],
    );
    assert_eq!(
        composer_of(&fixture.state).prompt.text().trim_end(),
        "first"
    );

    apply(&mut fixture.state, [session(SessionMessage::Submit)]);

    assert_eq!(fixture.state.error, None);
    assert_eq!(fixture.state.session.recall, None);
}

#[test]
fn opening_the_model_picker_reports_it_so_escape_stops_no_turn() {
    let fixture = fixture(Vec::new());
    let mut ui = simulator(view(&fixture.state));

    ui.click(Id::new(MODEL)).unwrap();

    let messages: Vec<Message> = ui.into_messages().collect();
    assert!(messages.contains(&Message::Picker(true)), "{messages:?}");
}

/// A fixture with a second session `b` of the same project, created by the backend; the
/// fixture's own session `a` is shown again.
fn two_sessions() -> (Fixture, SessionId) {
    two_sessions_with(Vec::new())
}

/// [`two_sessions`], with `records` in the transcript of the fixture's session `a`.
fn two_sessions_with(records: Vec<TranscriptRecord>) -> (Fixture, SessionId) {
    let mut fixture = fixture(records);
    let project = fixture.state.app.tree().projects[0].id.clone();
    let b = fixture
        .state
        .app
        .new_session(project, Scope::Project)
        .unwrap();
    let request = fixture
        .backend
        .calls()
        .iter()
        .rev()
        .find_map(|call| call.as_new_session().map(|(request, ..)| request))
        .unwrap();
    let created = BackendEvent::SessionCreated {
        request,
        session: b.clone(),
        backend_session: BackendSessionId::new("b-2"),
        config: config(),
    };
    apply(&mut fixture.state, [Message::Backend(created)]);
    select(&mut fixture.state, &fixture.session.clone());
    assert_eq!(fixture.state.error, None);
    (fixture, b)
}

fn select(state: &mut State, session: &SessionId) {
    apply(state, [Message::SelectSession(session.clone())]);
    state.tab = Tab::Session;
}

fn type_text(state: &mut State, typed: &str) {
    for character in typed.chars() {
        type_into_prompt(state, character);
    }
}

#[test]
fn each_session_keeps_its_own_draft() {
    let (mut fixture, b) = two_sessions();
    let a = fixture.session.clone();
    type_text(&mut fixture.state, "one");
    apply(
        &mut fixture.state,
        [session(SessionMessage::Attached(
            a.clone(),
            vec![PathBuf::from("/tmp/a.png")],
        ))],
    );

    select(&mut fixture.state, &b);
    {
        let mut ui = simulator(view(&fixture.state));
        assert!(ui.find("a.png").is_err());
    }
    assert_eq!(composer_of(&fixture.state).prompt.text(), "");
    type_text(&mut fixture.state, "two");

    select(&mut fixture.state, &a);
    simulator(view(&fixture.state)).find("a.png").unwrap();
    assert_eq!(composer_of(&fixture.state).prompt.text(), "one");
    assert_eq!(
        fixture.state.session.composer(&b).unwrap().prompt.text(),
        "two"
    );
}

#[test]
fn the_cursor_stays_where_it_was_left() {
    let (mut fixture, b) = two_sessions();
    let a = fixture.session.clone();
    type_text(&mut fixture.state, "abc");
    for _ in 0..2 {
        apply(
            &mut fixture.state,
            [session(SessionMessage::Prompt(text_editor::Action::Move(
                text_editor::Motion::Left,
            )))],
        );
    }

    select(&mut fixture.state, &b);
    select(&mut fixture.state, &a);
    type_text(&mut fixture.state, "X");

    assert_eq!(composer_of(&fixture.state).prompt.text(), "aXbc");
}

#[test]
fn a_paste_lands_in_the_session_it_was_started_in() {
    let (mut fixture, b) = two_sessions();
    let a = fixture.session.clone();
    fixture.state.session.clipboard = || Pasted::Nothing;
    let _reading = update(&mut fixture.state, session(SessionMessage::Paste));
    let _reading = update(&mut fixture.state, session(SessionMessage::Paste));
    assert_eq!(fixture.state.session.composer(&a).unwrap().reading, 2);

    select(&mut fixture.state, &b);
    apply(
        &mut fixture.state,
        [
            session(SessionMessage::Pasted(
                a.clone(),
                Pasted::Files(vec![PathBuf::from("/tmp/f.txt")]),
            )),
            session(SessionMessage::Pasted(a.clone(), Pasted::Text("hi".into()))),
        ],
    );

    let shown = fixture.state.session.composer(&a).unwrap();
    assert_eq!(shown.attachments, [PathBuf::from("/tmp/f.txt")]);
    assert_eq!(shown.prompt.text().trim_end(), "hi");
    assert_eq!(shown.reading, 0);
    let other = composer_of(&fixture.state);
    assert!(other.attachments.is_empty());
    assert_eq!(other.prompt.text().trim_end(), "");
}

#[test]
fn text_from_the_window_clipboard_lands_in_its_session() {
    let (mut fixture, b) = two_sessions();
    let a = fixture.session.clone();
    select(&mut fixture.state, &b);

    apply(
        &mut fixture.state,
        [session(SessionMessage::PastedText(
            a.clone(),
            Some("late".into()),
        ))],
    );

    let landed = fixture.state.session.composer(&a).unwrap();
    assert_eq!(landed.prompt.text().trim_end(), "late");
    assert_eq!(composer_of(&fixture.state).prompt.text().trim_end(), "");
}

#[test]
fn an_image_saved_after_a_switch_lands_in_its_session() {
    let (mut fixture, b) = two_sessions();
    let a = fixture.session.clone();
    let dir = temp_dir();
    fixture.store.set_attachment_root(dir.path());
    let saving = update(
        &mut fixture.state,
        session(SessionMessage::Pasted(a.clone(), Pasted::Image(pixel()))),
    );
    assert_eq!(fixture.state.session.composer(&a).unwrap().pasting, 1);
    select(&mut fixture.state, &b);

    apply(&mut fixture.state, [first_message(saving)]);

    let landed = fixture.state.session.composer(&a).unwrap();
    assert_eq!(landed.pasting, 0);
    assert_eq!(landed.attachments.len(), 1);
    assert!(composer_of(&fixture.state).attachments.is_empty());
}

#[test]
fn a_dialogs_files_land_in_the_session_it_was_opened_in() {
    let (mut fixture, b) = two_sessions();
    let a = fixture.session.clone();
    select(&mut fixture.state, &b);

    apply(
        &mut fixture.state,
        [session(SessionMessage::Attached(
            a.clone(),
            vec![PathBuf::from("/tmp/a.png")],
        ))],
    );

    assert_eq!(
        fixture.state.session.composer(&a).unwrap().attachments,
        [PathBuf::from("/tmp/a.png")]
    );
    assert!(composer_of(&fixture.state).attachments.is_empty());
}

#[test]
fn another_session_takes_input_while_one_is_sending() {
    let (mut fixture, b) = two_sessions();
    let a = fixture.session.clone();
    type_text(&mut fixture.state, "look");
    apply(
        &mut fixture.state,
        [session(SessionMessage::Attached(
            a.clone(),
            vec![PathBuf::from("/tmp/a.txt")],
        ))],
    );
    let preparing = update(&mut fixture.state, session(SessionMessage::Submit));
    assert!(composer_of(&fixture.state).sending);

    select(&mut fixture.state, &b);
    type_text(&mut fixture.state, "b");
    assert_eq!(composer_of(&fixture.state).prompt.text(), "b");
    select(&mut fixture.state, &a);
    type_text(&mut fixture.state, "x");
    assert_eq!(composer_of(&fixture.state).prompt.text(), "look");
    select(&mut fixture.state, &b);

    apply(&mut fixture.state, [first_message(preparing)]);
    fixture.answer_files();

    let sent = fixture.state.session.composer(&a).unwrap();
    assert_eq!(sent.prompt.text(), "");
    assert!(sent.attachments.is_empty());
    assert!(!sent.sending);
    assert_eq!(composer_of(&fixture.state).prompt.text(), "b");
    assert_eq!(fixture.state.error, None);
}

#[test]
fn prefill_goes_into_the_shown_sessions_draft() {
    let (mut fixture, b) = two_sessions();
    let a = fixture.session.clone();
    type_text(&mut fixture.state, "mine");
    select(&mut fixture.state, &b);

    let _focus = prefill_prompt(&mut fixture.state, "Changes: ");

    assert_eq!(composer_of(&fixture.state).prompt.text(), "Changes: ");
    assert_eq!(
        fixture.state.session.composer(&a).unwrap().prompt.text(),
        "mine"
    );
}

#[test]
fn a_deleted_sessions_composer_is_forgotten() {
    let (mut fixture, _b) = two_sessions();
    let a = fixture.session.clone();
    type_text(&mut fixture.state, "gone");

    fixture.state.app.delete(a.clone(), &[]).unwrap();
    crate::app::forget_sessions(&mut fixture.state, std::slice::from_ref(&a));

    assert!(fixture.state.session.composer(&a).is_none());
}

#[test]
fn a_late_paste_for_a_deleted_session_is_dropped() {
    let (mut fixture, _b) = two_sessions();
    let a = fixture.session.clone();
    fixture.state.app.delete(a.clone(), &[]).unwrap();
    crate::app::forget_sessions(&mut fixture.state, std::slice::from_ref(&a));

    apply(
        &mut fixture.state,
        [
            session(SessionMessage::Attached(
                a.clone(),
                vec![PathBuf::from("/tmp/a")],
            )),
            session(SessionMessage::Pasted(a.clone(), Pasted::Text("x".into()))),
            session(SessionMessage::PastedText(a.clone(), Some("x".into()))),
            session(SessionMessage::PasteSaved(
                a.clone(),
                Ok(PathBuf::from("/tmp/b")),
            )),
        ],
    );

    assert!(fixture.state.session.composer(&a).is_none());
}

/// An app over `store` with one Claude backend, as `partitur` loads it at start.
fn load_on(store: &MemoryStore, files: &partitur_core::testing::MemoryFiles) -> App {
    let (backends, default) = single_claude();
    App::load(
        Box::new(RecordingBackend::new()),
        Box::new(store.clone()),
        Box::new(store.clone()),
        Box::new(MemoryGit::new()),
        Box::new(files.clone()),
        backends,
        default,
        GlobalSettings::default(),
        Box::new(partitur_core::testing::FixedClock::default()),
    )
    .unwrap()
}

#[test]
fn a_saved_draft_shows_when_its_session_opens() {
    let dir = temp_dir();
    let store = MemoryStore::new();
    let files = partitur_core::testing::MemoryFiles::on_disk().with_settings_from(store.clone());
    let mut app = load_on(&store, &files);
    let project = partitur_core::testing::open_project(&mut app, &files, dir.path()).unwrap();
    let id = app.new_session(project, Scope::Project).unwrap();
    let draft = partitur_core::PromptDraft {
        text: "draft".into(),
        attachments: vec![PathBuf::from("/tmp/a.png")],
    };
    app.set_prompt_draft(&id, draft).unwrap();
    // Closing the window drops the app, which saves the draft.
    drop(app);

    let app = load_on(&store, &files);
    let mut state = crate::test_support::booted(app);
    select(&mut state, &id);

    simulator(view(&state)).find("a.png").unwrap();
    let shown = composer_of(&state);
    assert_eq!(shown.prompt.text(), "draft");
    assert_eq!(
        shown.prompt.cursor().position,
        iced::advanced::text::Position { line: 0, index: 5 }
    );
}

#[test]
fn typing_saves_after_a_quiet_second() {
    let mut fixture = fixture(Vec::new());
    type_text(&mut fixture.state, "hi");
    let since = fixture.state.session.unsaved_since.unwrap();
    assert_eq!(fixture.store.prompt_draft(&fixture.session), None);

    apply(
        &mut fixture.state,
        [session(SessionMessage::DraftTick(
            since + std::time::Duration::from_millis(500),
        ))],
    );
    assert_eq!(fixture.store.prompt_draft(&fixture.session), None);
    assert!(fixture.state.session.unsaved_since.is_some());

    apply(
        &mut fixture.state,
        [session(SessionMessage::DraftTick(since + DRAFT_QUIET))],
    );
    assert_eq!(
        fixture
            .store
            .prompt_draft(&fixture.session)
            .map(|draft| draft.text),
        Some("hi".to_owned())
    );
    assert_eq!(fixture.state.session.unsaved_since, None);
}

#[test]
fn a_landed_paste_marks_its_draft_unsaved() {
    let (mut fixture, b) = two_sessions();
    let a = fixture.session.clone();
    select(&mut fixture.state, &b);

    apply(
        &mut fixture.state,
        [session(SessionMessage::Pasted(
            a.clone(),
            Pasted::Files(vec![PathBuf::from("/tmp/f.txt")]),
        ))],
    );

    assert!(fixture.state.session.unsaved_since.is_some());
    assert_eq!(
        fixture
            .state
            .app
            .prompt_draft(&a)
            .map(|draft| draft.attachments.clone()),
        Some(vec![PathBuf::from("/tmp/f.txt")])
    );
    assert_eq!(fixture.state.app.prompt_draft(&b), None);
}

#[test]
fn moving_the_cursor_marks_nothing_unsaved() {
    let mut fixture = fixture(Vec::new());
    apply(
        &mut fixture.state,
        [session(SessionMessage::Prompt(text_editor::Action::Move(
            text_editor::Motion::Left,
        )))],
    );
    assert_eq!(fixture.state.session.unsaved_since, None);
}

#[test]
fn sending_saves_an_empty_draft() {
    let mut fixture = fixture(Vec::new());
    type_text(&mut fixture.state, "hi");
    let since = fixture.state.session.unsaved_since.unwrap();
    apply(
        &mut fixture.state,
        [session(SessionMessage::DraftTick(since + DRAFT_QUIET))],
    );
    assert!(fixture.store.prompt_draft(&fixture.session).is_some());

    apply(&mut fixture.state, [session(SessionMessage::Submit)]);
    fixture.answer_files();
    let since = fixture.state.session.unsaved_since.unwrap();
    apply(
        &mut fixture.state,
        [session(SessionMessage::DraftTick(since + DRAFT_QUIET))],
    );

    assert_eq!(fixture.store.prompt_draft(&fixture.session), None);
}

#[test]
fn a_prefill_marks_the_draft_unsaved() {
    let mut fixture = fixture(Vec::new());

    let _focus = prefill_prompt(&mut fixture.state, "Changes: ");

    assert!(fixture.state.session.unsaved_since.is_some());
    assert_eq!(
        fixture
            .state
            .app
            .prompt_draft(&fixture.session)
            .map(|draft| draft.text.clone()),
        Some("Changes: ".to_owned())
    );
}

#[test]
fn a_pasted_image_is_saved_in_its_sessions_attachment_folder() {
    let (mut fixture, b) = two_sessions();
    let a = fixture.session.clone();
    let root = temp_dir();
    fixture.store.set_attachment_root(root.path());
    let saving = update(
        &mut fixture.state,
        session(SessionMessage::Pasted(a.clone(), Pasted::Image(pixel()))),
    );
    select(&mut fixture.state, &b);

    apply(&mut fixture.state, [first_message(saving)]);

    let [path] = fixture
        .state
        .session
        .composer(&a)
        .unwrap()
        .attachments
        .as_slice()
    else {
        panic!("one attachment expected");
    };
    let folder = fixture.state.app.attachment_dir(&a).unwrap();
    assert!(path.starts_with(&folder), "{path:?} is not in {folder:?}");
    assert!(path.exists());
    assert_eq!(fixture.state.error, None);
}

#[test]
fn a_pasted_image_is_sent_from_the_attachment_folder() {
    let mut fixture = fixture(Vec::new());
    let root = temp_dir();
    fixture.store.set_attachment_root(root.path());
    let saving = update(
        &mut fixture.state,
        session(SessionMessage::Pasted(
            fixture.session.clone(),
            Pasted::Image(pixel()),
        )),
    );
    apply(&mut fixture.state, [first_message(saving)]);
    let pasted = composer_of(&fixture.state).attachments[0].clone();
    let original = std::fs::read(&pasted).unwrap();

    let preparing = update(&mut fixture.state, session(SessionMessage::Submit));
    apply(&mut fixture.state, [first_message(preparing)]);
    fixture.answer_files();

    assert_eq!(fixture.state.error, None);
    assert!(sent(&fixture));
    // The pasted file is copied under a fresh name, never onto itself.
    assert_eq!(std::fs::read(&pasted).unwrap(), original);
    let folder = fixture.state.app.attachment_dir(&fixture.session).unwrap();
    let copies: Vec<_> = std::fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.is_file() && path != &pasted && !path.to_string_lossy().ends_with(".preview.png")
        })
        .collect();
    assert_eq!(copies.len(), 1, "{copies:?}");
}

#[test]
fn an_image_chip_shows_its_thumbnail_and_name() {
    let mut fixture = fixture(Vec::new());
    let id = fixture.session.clone();
    apply(
        &mut fixture.state,
        [session(SessionMessage::Attached(
            id,
            vec![PathBuf::from("/tmp/a.png"), PathBuf::from("/tmp/b.txt")],
        ))],
    );
    let picture = iced::widget::image::Handle::from_rgba(1, 1, vec![0, 0, 0, 255]);
    apply(
        &mut fixture.state,
        [Message::Thumbnail(
            PathBuf::from("/tmp/a.png"),
            Some(picture),
        )],
    );

    let mut ui = simulator(view(&fixture.state));
    ui.find("a.png").unwrap();
    ui.find(Id::new("thumbnail-0")).unwrap();
    ui.find("b.txt").unwrap();
    assert!(ui.find(Id::new("thumbnail-1")).is_err());
}

#[test]
fn an_image_chip_waits_for_its_thumbnail_with_its_name_alone() {
    let mut fixture = fixture(Vec::new());
    let id = fixture.session.clone();
    apply(
        &mut fixture.state,
        [session(SessionMessage::Attached(
            id,
            vec![PathBuf::from("/tmp/a.png")],
        ))],
    );

    let mut ui = simulator(view(&fixture.state));
    ui.find("a.png").unwrap();
    assert!(ui.find(Id::new("thumbnail-0")).is_err());
}

fn drop_file(state: &mut State, path: &str) {
    apply(
        state,
        [session(SessionMessage::Dropped(PathBuf::from(path)))],
    );
}

#[test]
fn a_dropped_file_is_attached_to_the_shown_session() {
    let mut fixture = fixture(Vec::new());

    drop_file(&mut fixture.state, "/tmp/a.png");

    simulator(view(&fixture.state)).find("a.png").unwrap();
    assert!(fixture.state.session.unsaved_since.is_some());
    assert_eq!(
        fixture
            .state
            .app
            .prompt_draft(&fixture.session)
            .map(|draft| draft.attachments.clone()),
        Some(vec![PathBuf::from("/tmp/a.png")])
    );
}

#[test]
fn a_drop_on_another_tab_attaches_and_shows_the_session_tab() {
    let mut fixture = fixture(Vec::new());
    fixture.state.tab = Tab::Env;

    drop_file(&mut fixture.state, "/tmp/a.png");

    assert_eq!(fixture.state.tab, Tab::Session);
    assert_eq!(
        composer_of(&fixture.state).attachments,
        [PathBuf::from("/tmp/a.png")]
    );
}

#[test]
fn a_drop_without_a_session_does_nothing() {
    let mut fixture = fixture(Vec::new());
    fixture
        .state
        .app
        .delete(fixture.session.clone(), &[])
        .unwrap();
    crate::app::forget_sessions(&mut fixture.state, std::slice::from_ref(&fixture.session));
    fixture.state.tab = Tab::Projects;

    drop_file(&mut fixture.state, "/tmp/a.png");

    assert_eq!(fixture.state.tab, Tab::Projects);
    assert!(fixture.state.session.composers.is_empty());
    assert_eq!(fixture.state.error, None);
}

#[test]
fn a_drop_while_sending_is_ignored() {
    let mut fixture = with_a_file();
    shown_composer(&mut fixture.state).sending = true;

    drop_file(&mut fixture.state, "/tmp/b.png");

    assert_eq!(
        composer_of(&fixture.state).attachments,
        [PathBuf::from("/tmp/a.txt")]
    );
}

#[test]
fn a_drop_on_an_archived_session_is_ignored() {
    let mut fixture = fixture(Vec::new());
    fixture.state.app.archive(fixture.session.clone()).unwrap();
    fixture.state.tab = Tab::Env;

    drop_file(&mut fixture.state, "/tmp/a.png");

    assert_eq!(fixture.state.tab, Tab::Env);
    assert!(composer_of(&fixture.state).attachments.is_empty());
}

#[test]
fn a_send_that_finishes_in_another_session_leaves_the_shown_transcript_where_it_is() {
    let (mut fixture, b) = two_sessions();
    let a = fixture.session.clone();
    type_text(&mut fixture.state, "look");
    apply(
        &mut fixture.state,
        [session(SessionMessage::Attached(
            a.clone(),
            vec![PathBuf::from("/tmp/a.txt")],
        ))],
    );
    let preparing = update(&mut fixture.state, session(SessionMessage::Submit));
    select(&mut fixture.state, &b);
    fixture.state.session.visible = Some(Visible {
        bottom: 300.0,
        height: 400.0,
        width: 800.0,
    });

    apply(&mut fixture.state, [first_message(preparing)]);
    fixture.answer_files();

    assert!(sent(&fixture));
    assert_eq!(
        fixture.state.session.visible.map(|visible| visible.bottom),
        Some(300.0)
    );
}

#[test]
fn an_image_saved_for_a_deleted_session_is_removed_again() {
    let (mut fixture, _b) = two_sessions();
    let a = fixture.session.clone();
    let root = temp_dir();
    fixture.store.set_attachment_root(root.path());
    let saving = update(
        &mut fixture.state,
        session(SessionMessage::Pasted(a.clone(), Pasted::Image(pixel()))),
    );
    let folder = fixture.state.app.attachment_dir(&a).unwrap();
    fixture.state.app.delete(a.clone(), &[]).unwrap();
    crate::app::forget_sessions(&mut fixture.state, std::slice::from_ref(&a));
    let saved = first_message(saving);
    let Message::Session(SessionMessage::PasteSaved(_, Ok(path))) = &saved else {
        panic!("{saved:?}");
    };
    let path = path.clone();
    assert!(path.exists());

    let removing = update(&mut fixture.state, saved);
    let _ = runtime::task::into_stream(removing)
        .map(|actions| futures::executor::block_on(actions.collect::<Vec<_>>()));

    assert!(!path.exists());
    assert!(!folder.join("pasted").exists());
}

#[test]
fn a_recall_fills_only_the_shown_sessions_composer_and_becomes_its_draft() {
    let (mut fixture, b) = two_sessions_with(vec![
        TranscriptRecord::UserText("first".into()),
        TranscriptRecord::AgentText("One.".into()),
        TranscriptRecord::UserText("second".into()),
        TranscriptRecord::AgentText("Two.".into()),
    ]);
    let a = fixture.session.clone();

    apply(&mut fixture.state, [recall(RecallStep::Older)]);

    assert_eq!(
        composer_of(&fixture.state).prompt.text().trim_end(),
        "second"
    );
    assert_eq!(
        fixture
            .state
            .app
            .prompt_draft(&a)
            .map(|draft| draft.text.trim_end().to_owned()),
        Some("second".to_owned())
    );
    select(&mut fixture.state, &b);
    assert_eq!(composer_of(&fixture.state).prompt.text().trim_end(), "");
}

#[test]
fn typing_in_another_session_keeps_the_recall_of_the_first() {
    let (mut fixture, b) = two_sessions_with(vec![
        TranscriptRecord::UserText("first".into()),
        TranscriptRecord::AgentText("One.".into()),
        TranscriptRecord::UserText("second".into()),
        TranscriptRecord::AgentText("Two.".into()),
    ]);
    let a = fixture.session.clone();
    apply(&mut fixture.state, [recall(RecallStep::Older)]);

    select(&mut fixture.state, &b);
    type_text(&mut fixture.state, "elsewhere");
    select(&mut fixture.state, &a);
    apply(&mut fixture.state, [recall(RecallStep::Older)]);

    assert_eq!(
        composer_of(&fixture.state).prompt.text().trim_end(),
        "first"
    );
}

#[test]
fn a_send_that_lands_while_another_session_is_shown_ends_its_recall() {
    let (mut fixture, b) = two_sessions_with(vec![
        TranscriptRecord::UserText("first".into()),
        TranscriptRecord::AgentText("One.".into()),
    ]);
    let a = fixture.session.clone();
    apply(
        &mut fixture.state,
        [
            recall(RecallStep::Older),
            session(SessionMessage::Attached(
                a.clone(),
                vec![PathBuf::from("/tmp/a.txt")],
            )),
        ],
    );
    let preparing = update(&mut fixture.state, session(SessionMessage::Submit));
    select(&mut fixture.state, &b);

    apply(&mut fixture.state, [first_message(preparing)]);
    fixture.answer_files();

    assert!(sent(&fixture));
    assert_eq!(fixture.state.session.recall, None);
}

/// The link targets of the answer at `index` of the shown session.
fn answer_links(fixture: &Fixture, index: usize) -> Vec<String> {
    let items = fixture
        .state
        .session
        .markdown
        .items(&fixture.session, index)
        .unwrap();
    items
        .iter()
        .filter_map(|item| match item {
            iced::widget::markdown::Item::Paragraph(text) => Some(text),
            _ => None,
        })
        .flat_map(|text| {
            crate::prose::Ink(&theme::DARK)
                .spans(text, style::markdown())
                .iter()
                .filter_map(|span| span.link.clone())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The places the files port was asked to resolve, over every request.
fn resolves(fixture: &Fixture) -> Vec<MachinePath> {
    fixture
        .files
        .queries()
        .into_iter()
        .filter_map(|query| match query {
            partitur_core::FilesQuery::Resolve(paths) => Some(paths),
            _ => None,
        })
        .flatten()
        .collect()
}

#[test]
fn an_update_asks_the_files_port_whether_the_paths_an_answer_names_exist() {
    let mut fixture = fixture([TranscriptRecord::AgentText("edit src/a.rs now".into())]);
    let cwd = fixture.state.app.session_view().unwrap().cwd.clone();

    // The backend event's update handed the path to the port already.
    assert!(fixture.state.session.markdown.take_checks().is_empty());
    assert!(resolves(&fixture).contains(&cwd.join("src/a.rs")));
    let asked = fixture.files.queries().len();
    check_paths(&mut fixture.state);
    assert_eq!(fixture.files.queries().len(), asked);
}

#[test]
fn a_path_the_files_port_finds_becomes_a_link_in_the_answer() {
    let mut fixture = fixture([TranscriptRecord::AgentText(
        "edit src/a.rs and src/b.rs now".into(),
    )]);
    let cwd = fixture.state.app.session_view().unwrap().cwd.clone();
    std::fs::create_dir_all(on_disk(&cwd).join("src")).unwrap();
    std::fs::write(on_disk(&cwd).join("src/a.rs"), "").unwrap();
    // Forgetting the session's answers asks for its paths anew.
    fixture.state.session.markdown.forget(&fixture.session);
    sync_markdown(&mut fixture.state);

    check_paths(&mut fixture.state);

    // Nothing is known until the port answers.
    assert!(answer_links(&fixture, 0).is_empty());
    fixture.answer_files();
    assert_eq!(answer_links(&fixture, 0), ["src/a.rs"]);
}

#[test]
fn paths_stay_text_when_the_files_port_cannot_tell() {
    let mut fixture = fixture([TranscriptRecord::AgentText("edit src/a.rs now".into())]);
    let cwd = fixture.state.app.session_view().unwrap().cwd.clone();
    std::fs::create_dir_all(on_disk(&cwd).join("src")).unwrap();
    std::fs::write(on_disk(&cwd).join("src/a.rs"), "").unwrap();
    fixture.state.session.markdown.forget(&fixture.session);
    sync_markdown(&mut fixture.state);
    let checks = vec![(PathBuf::from("src/a.rs"), vec![cwd.join("src/a.rs")])];

    let session = fixture.session.clone();
    paths_checked(&mut fixture.state, &session, checks, None);

    assert!(answer_links(&fixture, 0).is_empty());
}

/// What refuses the file `name` for a session on `host`.
fn not_on_host(name: &str) -> String {
    format!("{name} is on this computer; copy it to host and name its path")
}

#[test]
fn a_file_a_host_cannot_read_is_refused_and_the_others_stay() {
    let (mut on, id) = session_on_host(Folder::MainCheckout);
    let state = &mut on.state;
    let _composer = shown_composer(state);
    let files = || vec![PathBuf::from("/tmp/a.txt"), PathBuf::from("/tmp/b.png")];

    drop_file(state, "/tmp/a.txt");
    assert_eq!(state.error, Some(not_on_host("a.txt")));
    drop_file(state, "/tmp/b.png");
    assert_eq!(composer_of(state).attachments, files()[1..]);

    state.error = None;
    apply(
        state,
        [session(SessionMessage::Attached(id.clone(), files()))],
    );
    assert_eq!(state.error, Some(not_on_host("a.txt")));
    assert_eq!(composer_of(state).attachments.len(), 2);

    state.error = None;
    let pasted = paste::Pasted::Files(files());
    apply(state, [session(SessionMessage::Pasted(id, pasted))]);
    assert_eq!(state.error, Some(not_on_host("a.txt")));
    assert_eq!(composer_of(state).attachments.len(), 3);
    assert!(!composer_of(state).attachments.contains(&files()[0]));
}

#[test]
fn a_file_that_is_a_picture_by_name_alone_is_refused_at_sending() {
    let (mut on, _) = session_on_host(Folder::MainCheckout);
    let dir = temp_dir();
    let fake = dir.path().join("x.png");
    std::fs::write(&fake, "a text by the name of a picture").unwrap();
    on.store.set_attachment_root(dir.path());
    let state = &mut on.state;
    shown_composer(state).prompt = text_editor::Content::with_text("look");
    drop_file(state, fake.to_str().unwrap());
    assert_eq!(state.error, None);
    let calls = on.backend.calls();

    let prepared = first_message(update(state, session(SessionMessage::Submit)));
    apply(state, [prepared]);

    assert_eq!(state.error, Some(not_on_host("x.png")));
    assert_eq!(on.backend.calls(), calls);
    assert_eq!(composer_of(state).prompt.text(), "look");
    assert_eq!(composer_of(state).attachments, [fake]);
    assert!(!composer_of(state).sending);
}

/// The request to run `git commit -am wip`, which offers to allow it once and to reject it.
fn commit_request() -> TranscriptRecord {
    let option = |id: &str, name: &str, kind| PermissionOption {
        id: PermissionOptionId::new(id),
        name: name.into(),
        kind,
    };
    TranscriptRecord::PermissionRequested {
        id: PermissionId(1),
        tool_call_id: ToolCallId::new("t-9"),
        title: "git commit -am wip".into(),
        kind: ToolKind::Execute,
        options: vec![
            option("allow", "Allow once", PermissionKind::AllowOnce),
            option("reject", "Reject", PermissionKind::RejectOnce),
        ],
        name: None,
        locations: Vec::new(),
        partitur_tool: false,
        command: Some("git commit -am wip".into()),
    }
}

/// The record that the check of [`commit_request`] came to `outcome`.
fn commit_checked(outcome: CheckOutcome) -> TranscriptRecord {
    TranscriptRecord::CommandChecked {
        id: PermissionId(1),
        outcome,
    }
}

/// The record that [`commit_request`] was answered with `option`, or cancelled.
fn commit_answered(option: Option<&str>) -> TranscriptRecord {
    TranscriptRecord::PermissionAnswered {
        id: PermissionId(1),
        option: option.map(PermissionOptionId::new),
    }
}

/// The outcome of a check judged `verdict` for `reason`.
fn judged(verdict: CommandVerdict, reason: &str) -> CheckOutcome {
    CheckOutcome::Judged {
        verdict,
        reason: CheckReason::from(reason.to_owned()),
    }
}

#[test]
fn a_command_card_shows_what_the_checker_answered() {
    let cases = [
        (
            judged(CommandVerdict::Writes, "it records a commit"),
            "checker · writes · it records a commit",
        ),
        (
            judged(CommandVerdict::NoWrites, "it only reads"),
            "checker · does not write · it only reads",
        ),
        (
            judged(CommandVerdict::Unsure, "a script"),
            "checker · unsure · a script",
        ),
        (
            CheckOutcome::TimedOut,
            "checker · no answer within 30 seconds",
        ),
        (CheckOutcome::Unreadable, "checker · unreadable answer"),
        (CheckOutcome::Failed, "checker · failed"),
        (
            CheckOutcome::NotSent,
            "not checked · the command contains characters the checker is not given",
        ),
    ];
    for mode in [iced::theme::Mode::Light, iced::theme::Mode::Dark] {
        for (outcome, line) in &cases {
            let mut fixture = fixture([commit_request(), commit_checked(outcome.clone())]);
            fixture.state.mode = mode;
            let mut ui = simulator(view(&fixture.state));
            assert_eq!(shown(&mut ui, line), 1, "{mode:?} {line}");
            ui.find("Allow once").unwrap();
            drop(ui);

            // The line stays once the request is settled.
            let session = fixture.session.clone();
            feed(&mut fixture.state, &session, commit_answered(Some("allow")));
            let mut ui = simulator(view(&fixture.state));
            assert_eq!(shown(&mut ui, line), 1, "{mode:?} {line}");
            ui.find("answered · Allow once").unwrap();
        }
    }
}

#[test]
fn a_card_without_a_check_has_no_line_about_one() {
    let fixture = fixture([commit_request()]);
    let mut ui = simulator(view(&fixture.state));
    let mut lines = 0;
    let _ = ui.find(|candidate: iced_test::selector::Candidate<'_>| {
        if let iced_test::selector::Candidate::Text { content, .. } = candidate
            && content.contains("check")
        {
            lines += 1;
        }
        None::<()>
    });
    assert_eq!(lines, 0);
}

#[test]
fn a_long_reason_wraps_and_is_shown_whole() {
    let height = |reason: &str| {
        let fixture = fixture([
            commit_request(),
            commit_checked(judged(CommandVerdict::Unsure, reason)),
        ]);
        let mut ui =
            crate::test_support::sized_simulator(Size::new(400.0, 800.0), view(&fixture.state));
        ui.find(format!("checker · unsure · {reason}").as_str())
            .unwrap()
            .bounds()
            .height
    };
    let long = "word ".repeat(40);
    let long = long.trim_end();
    assert_eq!(long.len(), 199);

    assert!(height(long) > 3.0 * height("word"));
}

#[test]
fn a_card_says_who_rejected_the_command() {
    let writes = || commit_checked(judged(CommandVerdict::Writes, "it records a commit"));
    let unsure = || commit_checked(judged(CommandVerdict::Unsure, "a script"));
    for (records, outcome) in [
        (
            vec![writes(), commit_answered(Some("reject"))],
            "rejected by the command checker",
        ),
        // Without an option that rejects, the checker's rejection cancels the request.
        (
            vec![writes(), commit_answered(None)],
            "rejected by the command checker",
        ),
        // The rejection could not be sent, and the user allowed it.
        (
            vec![writes(), commit_answered(Some("allow"))],
            "answered · Allow once",
        ),
        (
            vec![unsure(), commit_answered(Some("reject"))],
            "answered · Reject",
        ),
        (vec![commit_answered(Some("reject"))], "answered · Reject"),
        (vec![commit_answered(None)], "cancelled"),
    ] {
        let fixture = fixture(std::iter::once(commit_request()).chain(records.clone()));
        let mut ui = simulator(view(&fixture.state));
        assert_eq!(shown(&mut ui, outcome), 1, "{records:?}");
    }
}
