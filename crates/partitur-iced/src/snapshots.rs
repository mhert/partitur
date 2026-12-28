//! Renders the tabs (the Session tab also for a session that follows a workflow, the Spec
//! tab of such a session waiting at its plan's gate, the Session tab of an orchestrator in
//! the middle of a BMAD run and of its build child at its plan's gate, and the Session tab for an
//! orchestrator before and after its split is decided, with the split's branch settings open and
//! while its approval waits for git, and of a session that asks a question after one it asked was
//! answered, then once it is cancelled too, and of a session whose tool calls show a widget
//! painted, loading and unavailable), the card of an orchestrator's proposed settings for its child
//! (undecided, with its row open and approved), the settings' page of the hosts (with a row
//! unfolded, and with the form of a new host), the machines a folder is opened on and the sheet
//! that lists the folders of a host, the tree, a session and two sheets while their host is away,
//! the viewer over a session whose agent drew an SVG, the rows of a drawing, a page and a picture
//! an agent showed, in the conversation and in an orchestrator's timeline, the search panel (while
//! it searches and with its answer), the delete sheet of an orchestrator whose children work in
//! worktrees (before and after git has answered), and archiving (the tree with archived sessions,
//! the archive sheet, an archived session and the search panel listing archived sessions) and the
//! new-session sheet (for an orchestrator, and for a repository in each branch mode, while its
//! agent and git start, once they have answered and while Create waits for git) to PNG files in
//! both themes, for checking the interface by eye. Nothing is asserted about the pixels, so the
//! test is ignored by default:
//!
//! ```text
//! ICED_TEST_BACKEND=vello-cpu cargo test -p partitur-iced snapshots -- --ignored
//! ```
//!
//! The files land in `target/snapshots`, at twice the window's 1100 by 720 logical pixels. A
//! second test, run by default, walks the same screens and lays each window out without
//! writing anything, so a fixture that no longer reaches its state fails every test run.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use partitur_core::testing::on_disk;
use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};

use futures::channel::mpsc;
use iced::Size;
use iced::theme::Mode;
use iced_test::Simulator;
use partitur_core::testing::{
    Call, MemoryFiles, MemoryGit, MemoryStore, RecordingBackend, at, at_host, connect_host, host,
    repo_info, single_claude,
};
use partitur_core::{
    App, Approval, BackendEvent, BackendSessionId, BranchChoice, BranchMode, CheckOutcome,
    CheckReason, ChildChoice, CommandVerdict, CommitInfo, ConfigCategory, ConfigChoice, ConfigId,
    ConfigOption, ConfigValueId, Created, Diff, DiffLine, ExecutionMode, FileDiff, FileStatus,
    Folder, GlobalSettings, HitRank, HostEvent, HostFacts, HostPart, Hunk, LineKind, MatchTier,
    ModuleEvent, OrchestratorTool, PartiturTool, PermissionId, PermissionKind, PermissionOption,
    PermissionOptionId, PlannedTask, ProjectId, ProposalId, ProposedChild, Question,
    QuestionOption, RepositoryId, ReviewScope, Scope, SearchEvent, SearchHit, SentAttachment,
    SessionId, StopReason, Store, SuperpowersV7Event, ToolCallId, ToolKind, ToolStatus,
    TranscriptRecord, TypedCode, Widget, WidgetSlot,
};
use partitur_widget_host::testing::{RecordingWidgetHost, WidgetCall};
use partitur_widget_host::{LatestFrame, ViewId, WidgetHostEvent};
use tempfile::TempDir;

use crate::app::{Message, State, Tab, boot, update, view};
use crate::confirm_sheet::ConfirmMessage;
use crate::jump::JumpMessage;
use crate::new_session_sheet::NewSessionMessage;
use crate::open_sheet::OpenMessage;
use crate::projects_view::ProjectsMessage;
use crate::review_view::ReviewMessage;
use crate::session_view::{ProposalMessage, SessionMessage, SettingsMessage};
use crate::settings_sheet::{HostKey, HostMessage};
use crate::test_support::{
    HEAD, Orchestrated, START, attach, deliver, deliver_tool, deliver_widget, feed, first_output,
    host_settings, on_host, plain, read_message, reviewed, session_on_host, settle_files,
    settle_git, settle_ports,
};
use crate::{settings, theme};

/// The size of the rendered window, in logical pixels.
const WINDOW: Size = Size::new(1100.0, 720.0);

thread_local! {
    /// Whether [`render`] writes its files; the test that only walks the screens turns it off.
    static WRITE: Cell<bool> = const { Cell::new(true) };
}

/// Writes `state`'s window as `<name>-dark` and `<name>-light`, telling `state` the
/// desktop's preference first: some views take colours from it rather than from the theme
/// they are drawn with, and the Review tab colours its diff for it. With [`WRITE`] off it only lays the window out in both themes.
fn render(state: &mut State, name: &str) {
    if !WRITE.get() {
        for mode in [Mode::Dark, Mode::Light] {
            let _task = update(state, Message::SystemTheme(mode));
            crate::review_view::settle_colours(state);
            let _ui = Simulator::with_size(settings(), WINDOW, view(state));
        }
        return;
    }
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/snapshots");
    std::fs::create_dir_all(&folder).unwrap();
    for (mode, suffix) in [(Mode::Dark, "dark"), (Mode::Light, "light")] {
        let path = folder.join(format!("{name}-{suffix}"));
        // A snapshot is only written where no file is yet; an existing one is compared.
        for stale in std::fs::read_dir(&folder).unwrap().flatten() {
            if stale
                .file_name()
                .to_string_lossy()
                .starts_with(&format!("{name}-{suffix}-"))
            {
                std::fs::remove_file(stale.path()).unwrap();
            }
        }
        let _task = update(state, Message::SystemTheme(mode));
        // The Review tab colours its diff on a thread of its own; here it is done at once.
        crate::review_view::settle_colours(state);
        let mut ui = Simulator::with_size(settings(), WINDOW, view(state));
        let snapshot = ui.snapshot(&theme::theme(mode)).unwrap();
        assert!(snapshot.matches_image(&path).unwrap());
    }
}

/// Feeds `update` for `session` through the application, as its backend would report it.
fn report(state: &mut State, session: &SessionId, record: TranscriptRecord) {
    feed(state, session, record);
}

/// Ends the running turn of `session` the regular way.
fn end_turn(state: &mut State, session: &SessionId) {
    report(
        state,
        session,
        TranscriptRecord::TurnEnded(StopReason::EndTurn),
    );
}

/// A new session of the whole `project` that runs the turn `prompt` started. Its agent
/// titles it after the prompt, leaving out a leading skill such as `/brainstorming`.
fn prompted(
    state: &mut State,
    backend: &RecordingBackend,
    project: &ProjectId,
    prompt: &str,
) -> SessionId {
    let session = state
        .app
        .new_session(project.clone(), Scope::Project)
        .unwrap();
    attach(state, backend, &session, prompt);
    state.app.submit_prompt(prompt).unwrap();
    let title = match prompt.split_once(' ') {
        Some((skill, rest)) if skill.starts_with('/') => rest,
        _ => prompt,
    };
    report(state, &session, TranscriptRecord::Title(title.into()));
    session
}

/// How many seconds an hour and a day last.
const HOUR: u64 = 3_600;
const DAY: u64 = 24 * HOUR;

/// The time every snapshot is taken at, so relative times read the same on every run.
const NOW: u64 = 1_700_000_000;

/// The application over `store`, `backend` and `git`, as Partitur starts it, with the files
/// fake it reads the project folders through.
fn load(store: &MemoryStore, backend: &RecordingBackend, git: &MemoryGit) -> (State, MemoryFiles) {
    load_at_home(store, backend, git, None)
}

/// As [`load`], for a user whose home folder is `home`, which the window writes as `~`.
fn load_at_home(
    store: &MemoryStore,
    backend: &RecordingBackend,
    git: &MemoryGit,
    home: Option<&Path>,
) -> (State, MemoryFiles) {
    let (backends, default) = single_claude();
    let files = MemoryFiles::on_disk().with_settings_from(store.clone());
    let app = App::load(
        Box::new(backend.clone()),
        Box::new(store.clone()),
        Box::new(store.clone()),
        Box::new(git.clone()),
        Box::new(files.clone()),
        backends,
        default,
        GlobalSettings {
            home: home.map(at),
            ..GlobalSettings::default()
        },
        Box::new(partitur_core::testing::FixedClock::new(NOW)),
    )
    .unwrap();
    (boot(app, mpsc::unbounded().1, mpsc::unbounded().1).0, files)
}

/// Makes every session of `store` titled as a key of `ages` that long older, as if it had
/// been created and last active then.
fn age(store: &MemoryStore, ages: &[(&str, u64)]) {
    for project in store.load_projects().unwrap() {
        let mut sessions = store.load_sessions(project.id.clone()).unwrap();
        for session in &mut sessions {
            if let Some((_, by)) = ages.iter().find(|(title, _)| *title == session.title) {
                session.created_at -= by;
                session.last_activity = session.last_activity.saturating_sub(*by);
            }
        }
        store.save_sessions(project.id, &sessions).unwrap();
    }
}

/// Lets `orchestrator` propose one child per `(repository, title)` of `children`, approves
/// the proposal and returns the started children in the order of `children`. The tree lists
/// them the other way round, newest first.
fn split(
    state: &mut State,
    backend: &RecordingBackend,
    orchestrator: &SessionId,
    children: &[(&str, &str)],
) -> Vec<SessionId> {
    let id = ProposalId::new();
    let prompt = "Do your part";
    let proposed = children
        .iter()
        .map(|(repository, title)| ProposedChild {
            suggested: partitur_core::Suggested::default(),
            repository: RepositoryId::try_from(*repository).unwrap(),
            prompt: prompt.into(),
            title: (*title).into(),
            title_source: partitur_core::TitleSource::Given,
            base: None,
        })
        .collect();
    report(
        state,
        orchestrator,
        TranscriptRecord::ChildrenProposed {
            id: id.clone(),
            children: proposed,
        },
    );
    let choices = children
        .iter()
        .map(|(repository, title)| ChildChoice {
            repository: RepositoryId::try_from(*repository).unwrap(),
            prompt: prompt.into(),
            title: (*title).into(),
            auto_allow: false,
            review: partitur_core::ReviewMode::None,
            branch: BranchChoice::default(),
            backend: state.app.default_backend().clone(),
            model: None,
            effort: None,
            suggested: partitur_core::Suggested::default(),
            picked: partitur_core::Picked::default(),
        })
        .collect();
    let Approval::Started(started) = state
        .app
        .approve_proposal(orchestrator.clone(), id, choices)
        .unwrap()
    else {
        panic!("checked-out children start at once");
    };
    for child in &started {
        attach(state, backend, child, &child.to_string());
    }
    started
}

/// The run of Partitur before the one [`two_projects`] shows, over `store`, `backend` and
/// `git`: it opens `shop` and `taffle` and leaves sessions behind that, once Partitur starts
/// again, are idle or interrupted and were last active hours or days ago. Returns the two
/// projects and the idle `/brainstorming` session, whose usage is known once it is selected.
fn earlier_run(
    store: &MemoryStore,
    backend: &RecordingBackend,
    git: &MemoryGit,
    shop: &Path,
    taffle: &Path,
) -> (ProjectId, ProjectId, SessionId) {
    let (mut state, scans) = load_at_home(store, backend, git, shop.parent());
    let shop = partitur_core::testing::open_project(&mut state.app, &scans, shop).unwrap();
    let taffle = partitur_core::testing::open_project(&mut state.app, &scans, taffle).unwrap();

    // The older orchestrator: its child reported back and both are idle.
    let checkout = prompted(&mut state, backend, &shop, "Fix checkout 500");
    let fixes = split(
        &mut state,
        backend,
        &checkout,
        &[("backend", "Order totals")],
    );
    end_turn(&mut state, &checkout);
    for fix in &fixes {
        end_turn(&mut state, fix);
    }
    // The news that its child started, and then the child's result, each started another
    // turn of the orchestrator.
    end_turn(&mut state, &checkout);
    end_turn(&mut state, &checkout);

    // Left in its turn, so it is interrupted once Partitur starts again.
    prompted(
        &mut state,
        backend,
        &taffle,
        "Move commit dates to evenings",
    );
    let renamed = prompted(&mut state, backend, &taffle, "Rename config keys");
    end_turn(&mut state, &renamed);
    let mcp = prompted(
        &mut state,
        backend,
        &taffle,
        "/brainstorming Expose the internal MCP",
    );
    report(
        &mut state,
        &mcp,
        TranscriptRecord::Usage {
            used: 141_000,
            size: 1_000_000,
        },
    );
    end_turn(&mut state, &mcp);
    assert_eq!(state.error, None);
    drop(state);
    age(
        store,
        &[
            ("Fix checkout 500", DAY + 2 * HOUR),
            ("Order totals", DAY + 2 * HOUR),
            ("Move commit dates to evenings", 3 * DAY),
            ("Rename config keys", DAY + 5 * HOUR),
            ("Expose the internal MCP", 2 * HOUR),
        ],
    );

    (shop, taffle, mcp)
}

/// The Projects tab with every kind of row, and the folder its projects live in, which is the
/// user's home folder and must outlive the state.
///
/// The project `shop-app` has three repositories and two orchestrators: `Add gift cards`
/// waits for the user while one of its two children runs and the other is idle; the cursor
/// is on it, and its children are folded into their summary. `Fix checkout 500` and its
/// child have been idle since yesterday, folded too. The project `taffle` is a single
/// repository with a session that asks the user, a running `/brainstorming` one, one whose
/// turn just ended and, from earlier runs of Partitur, one idle for two hours, one idle since
/// yesterday and one interrupted three days ago. The context usage of the live sessions is
/// known. The window tells the activity four minutes after the last session started. The git
/// behind the projects knows every repository, each with `main` checked out, a branch
/// `develop` besides and `origin/main` on the remote.
fn two_projects() -> (State, RecordingBackend, MemoryGit, MemoryFiles, TempDir) {
    let root = TempDir::new().unwrap();
    let folder = partitur_process::canonical(root.path()).unwrap();
    let shop = folder.join("shop-app");
    let taffle = folder.join("taffle");
    let git = MemoryGit::new();
    let repositories = ["backend", "frontend", "infra"].map(|name| shop.join(name));
    for repository in repositories.iter().chain([&taffle]) {
        fs::create_dir_all(repository.join(".git")).unwrap();
        let info = repo_info(repository, "main", &["develop", "main"], &["origin/main"]);
        git.add_repository(repository.clone(), info);
    }
    fs::write(shop.join("AGENTS.md"), "rules").unwrap();

    let backend = RecordingBackend::new();
    let store = MemoryStore::new();
    let (shop, taffle, mcp) = earlier_run(&store, &backend, &git, &shop, &taffle);

    // This run.
    let (mut state, files) = load_at_home(&store, &backend, &git, Some(&folder));
    let _task = update(&mut state, crate::app::Message::SelectSession(mcp.clone()));
    let gift_cards = prompted(&mut state, &backend, &shop, "Add gift cards");
    let parts = split(
        &mut state,
        &backend,
        &gift_cards,
        &[("frontend", "Redeem form"), ("backend", "Gift card API")],
    );
    end_turn(&mut state, &parts[0]);
    report(
        &mut state,
        &parts[1],
        TranscriptRecord::Usage {
            used: 41_260,
            size: 200_000,
        },
    );
    report(
        &mut state,
        &gift_cards,
        TranscriptRecord::Usage {
            used: 32_000,
            size: 1_000_000,
        },
    );
    report(&mut state, &gift_cards, read_the_deploy_notes());

    let links = prompted(&mut state, &backend, &taffle, "Configurable link clicks");
    end_turn(&mut state, &links);
    let worktrees = prompted(
        &mut state,
        &backend,
        &taffle,
        "/brainstorming Worktree support for sessions that work on a branch of their own",
    );
    report(
        &mut state,
        &worktrees,
        TranscriptRecord::Title("Worktree support".into()),
    );
    report(
        &mut state,
        &worktrees,
        TranscriptRecord::Usage {
            used: 167_000,
            size: 1_000_000,
        },
    );
    let context = prompted(
        &mut state,
        &backend,
        &taffle,
        "Finer-grained context in Env",
    );
    report(
        &mut state,
        &context,
        TranscriptRecord::Usage {
            used: 68_000,
            size: 1_000_000,
        },
    );
    report(&mut state, &context, read_the_deploy_notes());

    let _task = update(&mut state, crate::app::Message::SelectSession(gift_cards));
    let _task = update(&mut state, Message::SelectTab(Tab::Projects));
    state.now = NOW + 4 * 60;
    assert_eq!(state.error, None);
    (state, backend, git, files, root)
}

/// The request to read the deploy notes, which makes a session wait for the user.
fn read_the_deploy_notes() -> TranscriptRecord {
    TranscriptRecord::PermissionRequested {
        id: PermissionId(1),
        tool_call_id: ToolCallId::new("t-1"),
        title: "Read the deploy notes".into(),
        kind: ToolKind::Read,
        options: vec![PermissionOption {
            id: PermissionOptionId::new("allow"),
            name: "Allow".into(),
            kind: PermissionKind::AllowOnce,
        }],
        name: None,
        locations: Vec::new(),
        partitur_tool: false,
        command: None,
    }
}

/// A child session on the Session tab with every kind of entry an agent's turn leaves, and
/// the folder its project lives in, which must outlive the state.
///
/// The orchestrator `Add gift cards` of the project `shop-app` started the child `Gift
/// card API` in the repository `backend`; the project and that repository each have an
/// `AGENTS.md`. The child got the orchestrator's prompt, thought
/// at length, read one file and wrote two, answered in two paragraphs and now asks for
/// permission to run the tests. Its backend offers a model and an effort, and its context
/// usage is known.
fn child_session() -> (State, TempDir) {
    let root = TempDir::new().unwrap();
    let shop = root.path().join("shop-app");
    for repository in ["backend", "frontend"] {
        fs::create_dir_all(shop.join(repository).join(".git")).unwrap();
    }
    fs::write(shop.join("AGENTS.md"), "rules").unwrap();
    fs::write(shop.join("backend").join("AGENTS.md"), "backend rules").unwrap();
    let backend = RecordingBackend::new();
    let (backends, default) = single_claude();
    let memory = MemoryStore::new();
    let files = MemoryFiles::on_disk().with_settings_from(memory.clone());
    let app = App::load(
        Box::new(backend.clone()),
        Box::new(memory.clone()),
        Box::new(memory),
        Box::new(MemoryGit::new()),
        Box::new(files.clone()),
        backends,
        default,
        GlobalSettings::default(),
        Box::new(partitur_core::testing::FixedClock::new(NOW)),
    )
    .unwrap();
    let mut state = boot(app, mpsc::unbounded().1, mpsc::unbounded().1).0;
    let project = partitur_core::testing::open_project(&mut state.app, &files, &shop).unwrap();
    let orchestrator = prompted(&mut state, &backend, &project, "Add gift cards");

    let repository = RepositoryId::try_from("backend").unwrap();
    let prompt = "Add a GiftCard entity, repository and REST endpoint. Codes are 16 chars, \
                 balance in cents. Follow AGENTS.md. Report the final API shape back.";
    let id = ProposalId::new();
    report(
        &mut state,
        &orchestrator,
        TranscriptRecord::ChildrenProposed {
            id: id.clone(),
            children: vec![ProposedChild {
                suggested: partitur_core::Suggested::default(),
                repository: repository.clone(),
                prompt: prompt.into(),
                title: "Gift card API".into(),
                title_source: partitur_core::TitleSource::Given,
                base: None,
            }],
        },
    );
    let choice = ChildChoice {
        repository,
        prompt: prompt.into(),
        title: "Gift card API".into(),
        auto_allow: false,
        review: partitur_core::ReviewMode::None,
        branch: BranchChoice::default(),
        backend: state.app.default_backend().clone(),
        model: None,
        effort: None,
        suggested: partitur_core::Suggested::default(),
        picked: partitur_core::Picked::default(),
    };
    let Approval::Started(started) = state
        .app
        .approve_proposal(orchestrator, id, vec![choice])
        .unwrap()
    else {
        panic!("a checked-out child starts at once");
    };
    let child = started[0].clone();
    attach(&mut state, &backend, &child, "b-child");
    // The files the prompts wait for are read, so they go out with their instructions.
    settle_files(&mut state, &files);
    let _task = update(
        &mut state,
        crate::app::Message::SelectSession(child.clone()),
    );

    let folder = state.app.session_view().unwrap().cwd.clone();
    for update in child_turn(on_disk(&folder)) {
        report(&mut state, &child, update);
    }
    assert_eq!(state.error, None);
    assert_eq!(state.tab, Tab::Session);
    (state, root)
}

/// A session of the project `partitur` that follows the superpowers workflow: its design
/// and its plan of eleven tasks were approved, and its agent works on task 4, whose test
/// has just passed.
fn superpowers() -> (State, TempDir) {
    let root = TempDir::new().unwrap();
    let folder = root.path().join("partitur");
    fs::create_dir_all(&folder).unwrap();
    let backend = RecordingBackend::new();
    let (mut state, files) = load(&MemoryStore::new(), &backend, &MemoryGit::new());
    let project = partitur_core::testing::open_project(&mut state.app, &files, &folder).unwrap();
    let session = prompted(
        &mut state,
        &backend,
        &project,
        "/brainstorming Worktree support",
    );
    let titles = [
        "Add the worktree path pattern",
        "Read worktrees from git",
        "List worktrees in the tree",
        "Add WorktreeFate to Session",
        "Ask what happens to a worktree on delete",
        "Remove the worktree with its session",
        "Keep a worktree that has changes",
        "Show the worktree in the breadcrumb",
        "Open a worktree from the jump panel",
        "Document worktree sessions",
        "Migrate stored sessions",
    ];
    let tasks = titles
        .iter()
        .zip(1..)
        .map(|(title, n)| PlannedTask {
            n,
            title: (*title).into(),
            files: Vec::new(),
        })
        .collect();
    let tool = |state: &mut State, event| {
        deliver_tool(state, session.clone(), ModuleEvent::from(event));
    };
    tool(
        &mut state,
        SuperpowersV7Event::StartSession {
            topic: "Worktree support".into(),
        },
    );
    tool(&mut state, SuperpowersV7Event::StartBrainstorming);
    tool(
        &mut state,
        SuperpowersV7Event::RequestDesignApproval {
            path: "docs/specs/worktrees.md".into(),
        },
    );
    end_turn(&mut state, &session);
    state.app.approve_gate(session.clone()).unwrap();
    tool(&mut state, SuperpowersV7Event::StartWritingPlan);
    tool(
        &mut state,
        SuperpowersV7Event::RequestPlanApproval {
            path: "docs/plans/worktrees.md".into(),
            tasks,
            checkpoints: vec![3, 6, 9],
        },
    );
    end_turn(&mut state, &session);
    state.app.approve_gate(session.clone()).unwrap();
    tool(
        &mut state,
        SuperpowersV7Event::StartExecution {
            mode: ExecutionMode::Subagent,
        },
    );
    for n in 1..=3 {
        tool(&mut state, SuperpowersV7Event::StartTask { n, note: None });
        tool(&mut state, SuperpowersV7Event::FinishTask { n, note: None });
    }
    tool(
        &mut state,
        SuperpowersV7Event::StartTask { n: 4, note: None },
    );
    tool(
        &mut state,
        SuperpowersV7Event::WriteFailingTest { n: 4, note: None },
    );
    tool(
        &mut state,
        SuperpowersV7Event::MakeTestPass { n: 4, note: None },
    );
    report(
        &mut state,
        &session,
        TranscriptRecord::AgentText(
            "Refactor next: fold the two match arms into `WorktreeFate::from_git`, then \
             commit and move to task 5."
                .into(),
        ),
    );
    let _task = update(&mut state, Message::SelectTab(Tab::Session));
    assert_eq!(state.error, None);
    (state, root)
}

/// The stories of the four epics of the `invoices` run, by epic.
const INVOICE_STORIES: [&[&str]; 4] = [
    &["Invoice data model", "Number invoices per year"],
    &[
        "Draft an invoice",
        "Add line items",
        "Compute taxes per line",
        "Preview the PDF",
        "Send by email",
        "Track payment status",
        "Remind overdue invoices",
        "Export to accounting",
    ],
    &["Customer portal"],
    &["Audit log"],
];

/// The reports of the `invoices` run: on the project path, its PRD, architecture and story
/// plan written, sprint planning done and stories 1.1 to 2.2 done, story 2.3 in review by
/// `Quinn · qa`.
fn invoice_run() -> Vec<partitur_core::workflow::bmad_v6_12::Event> {
    use partitur_core::workflow::bmad_v6_12::{
        EpicPlan, Event, PlanningDoc, RunPath, StoryOutcome, StoryRef,
    };

    let epics = INVOICE_STORIES
        .iter()
        .zip(1..)
        .map(|(stories, epic)| EpicPlan {
            id: epic.to_string(),
            title: format!("Epic {epic}"),
            stories: stories
                .iter()
                .zip(1..)
                .map(|(title, n)| StoryRef {
                    id: format!("{epic}.{n}"),
                    title: (*title).into(),
                })
                .collect(),
        })
        .collect();
    let mut events = vec![
        Event::StartRun {
            topic: "Invoicing".into(),
            path: RunPath::Project,
        },
        Event::StartPlanning {
            doc: PlanningDoc::Prd,
            persona: Some("John · pm".into()),
        },
        Event::StartPlanning {
            doc: PlanningDoc::Architecture,
            persona: Some("Winston · architect".into()),
        },
        Event::PlanStories { epics },
        Event::StartSprintPlanning {
            persona: Some("Bob · sm".into()),
        },
    ];
    for id in ["1.1", "1.2", "2.1", "2.2"] {
        events.push(Event::StartStory {
            id: id.into(),
            path: Some(format!("docs/stories/{id}.md").into()),
            persona: Some("Amelia · dev".into()),
        });
        events.push(Event::FinishStory {
            id: id.into(),
            outcome: StoryOutcome::Done,
        });
    }
    events.push(Event::StartStory {
        id: "2.3".into(),
        path: Some("docs/stories/2.3.md".into()),
        persona: Some("Amelia · dev".into()),
    });
    events.push(Event::StartStoryReview {
        id: "2.3".into(),
        persona: Some("Quinn · qa".into()),
    });
    events
}

/// An orchestrator of the project `invoices`, with the repositories `api` and `web`, that
/// reported [`invoice_run`], on the Session tab; and the build child it started in `api` for
/// story 2.3, attached and running.
fn bmad_run() -> (State, SessionId, TempDir) {
    let root = TempDir::new().unwrap();
    let folder = root.path().join("invoices");
    for repository in ["api", "web"] {
        fs::create_dir_all(folder.join(repository).join(".git")).unwrap();
    }
    let backend = RecordingBackend::new();
    let (mut state, files) = load(&MemoryStore::new(), &backend, &MemoryGit::new());
    let project = partitur_core::testing::open_project(&mut state.app, &files, &folder).unwrap();
    let orchestrator = prompted(&mut state, &backend, &project, "Invoicing");
    for event in invoice_run() {
        deliver_tool(
            &mut state,
            orchestrator.clone(),
            PartiturTool::Workflow(event.into()),
        );
    }

    let repository = RepositoryId::try_from("api").unwrap();
    let prompt = "Build story 2.3, Compute taxes per line, from docs/stories/2.3.md.";
    let id = ProposalId::new();
    report(
        &mut state,
        &orchestrator,
        TranscriptRecord::ChildrenProposed {
            id: id.clone(),
            children: vec![ProposedChild {
                suggested: partitur_core::Suggested::default(),
                repository: repository.clone(),
                prompt: prompt.into(),
                title: "Story 2.3 · taxes".into(),
                title_source: partitur_core::TitleSource::Given,
                base: None,
            }],
        },
    );
    let choice = ChildChoice {
        repository,
        prompt: prompt.into(),
        title: "Story 2.3 · taxes".into(),
        auto_allow: false,
        review: partitur_core::ReviewMode::None,
        branch: BranchChoice::default(),
        backend: state.app.default_backend().clone(),
        model: None,
        effort: None,
        suggested: partitur_core::Suggested::default(),
        picked: partitur_core::Picked::default(),
    };
    let Approval::Started(started) = state
        .app
        .approve_proposal(orchestrator.clone(), id, vec![choice])
        .unwrap()
    else {
        panic!("a checked-out child starts at once");
    };
    let child = started[0].clone();
    attach(&mut state, &backend, &child, "b-child");
    report(
        &mut state,
        &orchestrator,
        TranscriptRecord::AgentText(
            "Story 2.3 is built. Quinn reviews it next, against the tax rules in the \
             architecture."
                .into(),
        ),
    );
    let _task = update(&mut state, crate::app::Message::SelectSession(orchestrator));
    let _task = update(&mut state, Message::SelectTab(Tab::Session));
    assert_eq!(state.error, None);
    (state, child, root)
}

/// Shows `child`, the build child of [`bmad_run`], at its plan's gate: Amelia planned the
/// build of story 2.3 and waits for the user's approval, its turn ended.
fn bmad_child(state: &mut State, child: &SessionId) {
    use partitur_core::workflow::bmad_v6_12::{Event, WorkflowKind};

    let _task = update(state, crate::app::Message::SelectSession(child.clone()));
    let events = [
        Event::StartWorkflow {
            kind: WorkflowKind::Build,
            persona: Some("Amelia · dev".into()),
            story: Some("2.3".into()),
            epic: Some("2".into()),
        },
        Event::RequestBuildPlanApproval {
            story: "2.3".into(),
            path: "docs/plans/story-2.3.md".into(),
        },
    ];
    for event in events {
        deliver_tool(state, child.clone(), PartiturTool::Workflow(event.into()));
    }
    report(
        state,
        child,
        TranscriptRecord::AgentText(
            "The plan computes the tax on each line from its rate and rounds per line, \
             then sums. Approve it and I build it test first."
                .into(),
        ),
    );
    end_turn(state, child);
    let _task = update(state, Message::SelectTab(Tab::Session));
    assert_eq!(state.error, None);
}

/// The plan the `flow-spec` snapshot shows, as the agent wrote it.
const WORKTREE_PLAN: &str = "# Worktree support — implementation plan

Each session gets its own git worktree under `.worktrees/<name>`, created on the first \
prompt and removed or kept on archive. The base branch defaults to the repository's default \
branch.

## Out of scope

Branch and worktree selection in the new-session sheet, which [a later plan](https://example.com) covers.
";

/// A session of the project `partitur` that follows the superpowers workflow on the Spec
/// tab: its design was approved and its plan of eleven tasks, read from its file, waits for
/// the user's approval.
fn plan_gate() -> (State, TempDir) {
    let root = TempDir::new().unwrap();
    let folder = root.path().join("partitur");
    fs::create_dir_all(&folder).unwrap();
    let backend = RecordingBackend::new();
    let (mut state, files) = load(&MemoryStore::new(), &backend, &MemoryGit::new());
    let project = partitur_core::testing::open_project(&mut state.app, &files, &folder).unwrap();
    let session = prompted(
        &mut state,
        &backend,
        &project,
        "/brainstorming Worktree support",
    );
    let tasks = [
        (
            "Add the Worktree struct and git helpers",
            "src/git/worktree.rs",
        ),
        (
            "Create the worktree on the first prompt",
            "src/session/start.rs",
        ),
        (
            "Show the worktree in the tree row and Env",
            "src/ui/tree.rs, env.rs",
        ),
        ("Add WorktreeFate to Session", "src/model/session.rs"),
        (
            "Ask what happens to a worktree on delete",
            "src/ui/sheet.rs",
        ),
        (
            "Remove the worktree with its session",
            "src/git/worktree.rs",
        ),
        ("Keep a worktree that has changes", "src/git/worktree.rs"),
        (
            "Show the worktree in the breadcrumb",
            "src/ui/breadcrumb.rs",
        ),
        ("Open a worktree from the jump panel", "src/ui/jump.rs"),
        ("Document worktree sessions", "README.md"),
        ("Migrate stored sessions", "src/store.rs"),
    ]
    .iter()
    .zip(1..)
    .map(|((title, files), n)| PlannedTask {
        n,
        title: (*title).into(),
        files: vec![(*files).into()],
    })
    .collect();
    let tool = |state: &mut State, event| {
        deliver_tool(state, session.clone(), ModuleEvent::from(event));
    };
    tool(
        &mut state,
        SuperpowersV7Event::StartSession {
            topic: "Worktree support".into(),
        },
    );
    tool(&mut state, SuperpowersV7Event::StartBrainstorming);
    tool(
        &mut state,
        SuperpowersV7Event::RequestDesignApproval {
            path: "docs/specs/2026-11-12-worktree-support-design.md".into(),
        },
    );
    end_turn(&mut state, &session);
    state.app.approve_gate(session.clone()).unwrap();
    tool(&mut state, SuperpowersV7Event::StartWritingPlan);
    tool(
        &mut state,
        SuperpowersV7Event::RequestPlanApproval {
            path: "docs/plans/2026-11-12-worktree-support.md".into(),
            tasks,
            checkpoints: vec![3, 6, 9],
        },
    );
    end_turn(&mut state, &session);
    let _task = update(&mut state, Message::SelectTab(Tab::Spec));
    let read = read_message(&state, "plan", Ok(WORKTREE_PLAN.into()));
    let _task = update(&mut state, read);
    assert_eq!(state.tab, Tab::Spec);
    assert_eq!(state.error, None);
    (state, root)
}

/// Takes `session`, which waits at its design, through its plan of eleven tasks to the
/// start of task 4.
fn executes_task_four(state: &mut State, session: &SessionId) {
    let tool = |state: &mut State, session: &SessionId, event| {
        deliver_tool(state, session.clone(), ModuleEvent::from(event));
    };
    tool(state, session, SuperpowersV7Event::StartWritingPlan);
    let tasks = (1..=11)
        .map(|n| PlannedTask {
            n,
            title: format!("Task {n}"),
            files: Vec::new(),
        })
        .collect();
    tool(
        state,
        session,
        SuperpowersV7Event::RequestPlanApproval {
            path: "docs/plans/worktrees.md".into(),
            tasks,
            checkpoints: Vec::new(),
        },
    );
    end_turn(state, session);
    state.app.approve_gate(session.clone()).unwrap();
    tool(
        state,
        session,
        SuperpowersV7Event::StartExecution {
            mode: ExecutionMode::Subagent,
        },
    );
    for n in 1..=3 {
        tool(
            state,
            session,
            SuperpowersV7Event::StartTask { n, note: None },
        );
        tool(
            state,
            session,
            SuperpowersV7Event::FinishTask { n, note: None },
        );
    }
    tool(
        state,
        session,
        SuperpowersV7Event::StartTask { n: 4, note: None },
    );
}

/// The Projects tab of the project `partitur` with four sessions: one that waits for the
/// user's approval of its design, one that executes task 4 of 11 of its plan, one that
/// brainstorms and one that follows no workflow.
fn flow_projects() -> (State, TempDir) {
    let root = TempDir::new().unwrap();
    let folder = root.path().join("partitur");
    fs::create_dir_all(&folder).unwrap();
    let backend = RecordingBackend::new();
    let (mut state, files) = load(&MemoryStore::new(), &backend, &MemoryGit::new());
    let project = partitur_core::testing::open_project(&mut state.app, &files, &folder).unwrap();
    let tool = |state: &mut State, session: &SessionId, event| {
        deliver_tool(state, session.clone(), ModuleEvent::from(event));
    };
    let start = |state: &mut State, session: &SessionId, topic: &str| {
        tool(
            state,
            session,
            SuperpowersV7Event::StartSession {
                topic: topic.into(),
            },
        );
        tool(state, session, SuperpowersV7Event::StartBrainstorming);
    };

    let plain = prompted(&mut state, &backend, &project, "Fix the flaky sync test");
    end_turn(&mut state, &plain);

    let brainstorming = prompted(
        &mut state,
        &backend,
        &project,
        "/brainstorming Offline mode for the sync",
    );
    start(&mut state, &brainstorming, "Offline mode for the sync");

    let executing = prompted(
        &mut state,
        &backend,
        &project,
        "/brainstorming Worktree support",
    );
    start(&mut state, &executing, "Worktree support");
    tool(
        &mut state,
        &executing,
        SuperpowersV7Event::RequestDesignApproval {
            path: "docs/specs/worktrees.md".into(),
        },
    );
    end_turn(&mut state, &executing);
    state.app.approve_gate(executing.clone()).unwrap();
    executes_task_four(&mut state, &executing);

    let gated = prompted(
        &mut state,
        &backend,
        &project,
        "/brainstorming Keyboard shortcuts for the tree",
    );
    start(&mut state, &gated, "Keyboard shortcuts for the tree");
    tool(
        &mut state,
        &gated,
        SuperpowersV7Event::RequestDesignApproval {
            path: "docs/specs/shortcuts.md".into(),
        },
    );
    end_turn(&mut state, &gated);

    let _task = update(&mut state, Message::SelectTab(Tab::Projects));
    assert_eq!(state.error, None);
    (state, root)
}

/// The options a backend offers: the model `opus` and the effort `high`, each with one
/// other value to pick.
fn picker_options() -> Vec<ConfigOption> {
    let picker = |id: &str, category, current: &str, other: &str| ConfigOption {
        id: ConfigId::new(id),
        name: id.into(),
        category,
        current: ConfigValueId::new(current),
        choices: [current, other]
            .map(|value| ConfigChoice {
                id: ConfigValueId::new(value),
                name: value.into(),
            })
            .into(),
    };
    vec![
        picker("model", ConfigCategory::Model, "opus", "sonnet"),
        picker("effort", ConfigCategory::Effort, "high", "medium"),
    ]
}

/// [`picker_options`] as the update a running agent reports.
fn pickers() -> TranscriptRecord {
    TranscriptRecord::ConfigOptions(picker_options())
}

/// The session of [`child_session`] after two commands the command checker judged: one it
/// rejected, with a long reason, and one it was unsure about, which waits for the user.
///
/// Only an orchestrator's commands are checked, but the cards are the same in every session.
fn checked_commands() -> (State, TempDir) {
    let (mut state, folder) = child_session();
    let session = state.app.session_view().unwrap().id.clone();
    let option = |id: &str, name: &str, kind| PermissionOption {
        id: PermissionOptionId::new(id),
        name: name.into(),
        kind,
    };
    let request = |id: u64, title: &str| TranscriptRecord::PermissionRequested {
        id: PermissionId(id),
        tool_call_id: ToolCallId::new(format!("t-{id}")),
        title: title.into(),
        kind: ToolKind::Execute,
        options: vec![
            option("allow", "Allow once", PermissionKind::AllowOnce),
            option("reject", "Reject", PermissionKind::RejectOnce),
        ],
        name: None,
        locations: Vec::new(),
        partitur_tool: false,
        command: None,
    };
    let checked = |id: u64, verdict, reason: &str| TranscriptRecord::CommandChecked {
        id: PermissionId(id),
        outcome: CheckOutcome::Judged {
            verdict,
            reason: CheckReason::from(reason.to_owned()),
        },
    };
    for record in [
        request(11, "git -C backend commit -am wip"),
        checked(
            11,
            CommandVerdict::Writes,
            "The command git -C backend commit -am wip records a commit in the protected backend \
             repository, which the free folders do not cover, so the whole command writes.",
        ),
        TranscriptRecord::PermissionAnswered {
            id: PermissionId(11),
            option: Some(PermissionOptionId::new("reject")),
        },
        request(12, "backend/scripts/sync.sh --all"),
        checked(
            12,
            CommandVerdict::Unsure,
            "The command runs a script whose effect on the repositories cannot be known.",
        ),
    ] {
        report(&mut state, &session, record);
    }
    (state, folder)
}

/// What the agent of [`child_session`]'s child reported in its turn, the child working in
/// `folder`: the options of its backend, a long thought, three calls on files, an answer of
/// two paragraphs with inline code, a permission request and its context usage.
fn child_turn(folder: &Path) -> Vec<TranscriptRecord> {
    let call = |id: &str, kind, title: &str, file: &str| TranscriptRecord::ToolCall {
        id: ToolCallId::new(id),
        title: title.into(),
        kind,
        status: ToolStatus::Completed,
        content: Vec::new(),
        locations: vec![folder.join(file)],
        raw_input: None,
        call_result: None,
        widget: None,
    };
    let option = |id: &str, name: &str, kind| PermissionOption {
        id: PermissionOptionId::new(id),
        name: name.into(),
        kind,
    };
    vec![
        pickers(),
        TranscriptRecord::AgentThought(
            "The repo uses API Platform, so a state processor fits better than a controller. \
             GiftCard as an aggregate root keeps the balance invariant in one place, and the \
             redeem route stays a thin state processor."
                .into(),
        ),
        call(
            "t-1",
            ToolKind::Read,
            "Read Order.php",
            "src/Entity/Order.php",
        ),
        call(
            "t-2",
            ToolKind::Edit,
            "Write GiftCard.php",
            "src/Entity/GiftCard.php",
        ),
        call(
            "t-3",
            ToolKind::Edit,
            "Write RedeemProcessor.php",
            "src/State/RedeemProcessor.php",
        ),
        TranscriptRecord::AgentText(
            "Entity, repository and the `POST /gift-cards/{code}/redeem` processor are in \
             place. The suite has to run before I report the API shape.\n\nNext: migration, \
             then report the API shape to the orchestrator."
                .into(),
        ),
        TranscriptRecord::PermissionRequested {
            id: PermissionId(1),
            tool_call_id: ToolCallId::new("t-4"),
            title: "bin/phpunit --testsuite gift-cards".into(),
            kind: ToolKind::Execute,
            options: vec![
                option("allow", "Allow once", PermissionKind::AllowOnce),
                option("always", "Always allow", PermissionKind::AllowAlways),
                option("reject", "Reject", PermissionKind::RejectOnce),
            ],
            name: None,
            locations: Vec::new(),
            partitur_tool: false,
            command: None,
        },
        TranscriptRecord::Usage {
            used: 41_260,
            size: 200_000,
        },
    ]
}

/// An orchestrator on the Session tab whose proposed split waits for the user, the backend
/// and the git that record their calls, the orchestrator and the folder its project lives
/// in, which must outlive the state.
///
/// The project `shop-app` has the repositories `backend`, `frontend` and `infra`, each with
/// `main` checked out, a branch `develop` besides and `origin/main` on the remote. The
/// orchestrator `Add gift cards` was made in the new-session sheet, so its children start in
/// Worktree mode on the branch `feat/checkout-fix`. It got the user's prompt, thought at
/// length and proposed a child for `backend` and one for `frontend`; its turn is over, its
/// backend offers a model and an effort, and git has not described the children's
/// repositories yet.
fn proposed_split() -> (
    State,
    RecordingBackend,
    MemoryGit,
    MemoryFiles,
    SessionId,
    TempDir,
) {
    let root = TempDir::new().unwrap();
    let shop = partitur_process::canonical(root.path())
        .unwrap()
        .join("shop-app");
    let git = MemoryGit::new();
    for repository in ["backend", "frontend", "infra"].map(|name| shop.join(name)) {
        fs::create_dir_all(repository.join(".git")).unwrap();
        let info = repo_info(&repository, "main", &["develop", "main"], &["origin/main"]);
        git.add_repository(repository, info);
    }
    let backend = RecordingBackend::new();
    let (backends, default) = single_claude();
    let memory = MemoryStore::new();
    let files = MemoryFiles::on_disk().with_settings_from(memory.clone());
    let app = App::load(
        Box::new(backend.clone()),
        Box::new(memory.clone()),
        Box::new(memory),
        Box::new(git.clone()),
        Box::new(files.clone()),
        backends,
        default,
        GlobalSettings::default(),
        Box::new(partitur_core::testing::FixedClock::new(NOW)),
    )
    .unwrap();
    let mut state = boot(app, mpsc::unbounded().1, mpsc::unbounded().1).0;
    let project = partitur_core::testing::open_project(&mut state.app, &files, &shop).unwrap();
    state.app.prepare_session(project, Scope::Project).unwrap();
    warm_up(&mut state, &backend);
    let _task = settle_ports(&mut state, &git, &files);
    state.app.draft_mode(BranchMode::Worktree).unwrap();
    state.app.draft_branch("feat/checkout-fix".into()).unwrap();
    let Created::Session(orchestrator) = state.app.create_from_draft().unwrap() else {
        panic!("an orchestrator makes no branch of its own");
    };
    state
        .app
        .submit_prompt(
            "Add gift cards\n\nCustomers buy a code, redeem it at checkout, balance is \
             tracked. Each repo follows its own AGENTS.md.",
        )
        .unwrap();
    let child = |repository: &str, title: &str, prompt: &str| ProposedChild {
        suggested: partitur_core::Suggested::default(),
        repository: RepositoryId::try_from(repository).unwrap(),
        prompt: prompt.into(),
        title: title.into(),
        title_source: partitur_core::TitleSource::Given,
        base: None,
    };
    let updates = [
        pickers(),
        TranscriptRecord::AgentThought(
            "Read all three AGENTS.md. Infra ships images from main, so no infra change. \
             Frontend depends on backend's endpoint shape, so backend reports it back first."
                .into(),
        ),
        TranscriptRecord::Usage {
            used: 12_300,
            size: 200_000,
        },
    ];
    for update in updates {
        report(&mut state, &orchestrator, update);
    }
    // The proposal comes through the orchestrator's tool, so the session waits for the
    // user once its turn is over.
    let proposal = OrchestratorTool::ProposeChildren(vec![
        child(
            "backend",
            "Gift card API",
            "GiftCard entity, repository, REST endpoint to redeem. Codes 16 chars, balance in \
             cents. Report the final API shape back.",
        ),
        child(
            "frontend",
            "Redeem form",
            "Redeem field in checkout, gift-card product page. Use the endpoint shape backend \
             reports.",
        ),
    ]);
    deliver_tool(&mut state, orchestrator.clone(), proposal);
    end_turn(&mut state, &orchestrator);
    let _task = update(&mut state, Message::SelectTab(Tab::Session));
    assert_eq!(state.error, None);
    (state, backend, git, files, orchestrator, root)
}

/// A plain session in the repository `backend` of the project `shop-app`, working in a
/// worktree of its branch `feat/gift-cards` made from `main`, that proposed a sibling session
/// for the frontend's part once its turn was over; the card's row shows its form, with the
/// sibling's branch name typed in. Returns the state, the git and the proposal.
fn proposed_session() -> (State, MemoryGit, MemoryFiles, ProposalId, TempDir) {
    let root = TempDir::new().unwrap();
    let shop = partitur_process::canonical(root.path())
        .unwrap()
        .join("shop-app");
    let git = MemoryGit::new();
    for repository in ["backend", "frontend"].map(|name| shop.join(name)) {
        fs::create_dir_all(repository.join(".git")).unwrap();
        let info = repo_info(&repository, "main", &["develop", "main"], &["origin/main"]);
        git.add_repository(repository, info);
    }
    let backend = RecordingBackend::new();
    let (mut state, files) = load(&MemoryStore::new(), &backend, &git);
    let project = partitur_core::testing::open_project(&mut state.app, &files, &shop).unwrap();
    let scope = Scope::Repository(RepositoryId::try_from("backend").unwrap());
    state.app.prepare_session(project, scope).unwrap();
    warm_up(&mut state, &backend);
    let _task = settle_ports(&mut state, &git, &files);
    state.app.draft_mode(BranchMode::Worktree).unwrap();
    state.app.draft_branch("feat/gift-cards".into()).unwrap();
    assert!(matches!(
        state.app.create_from_draft().unwrap(),
        Created::Pending
    ));
    let _task = settle_ports(&mut state, &git, &files);
    let session = state
        .app
        .current_session()
        .expect("the worktree session is made once git and the files port have answered");
    attach(&mut state, &backend, &session, "b-proposer");
    state.app.submit_prompt("Add the gift card API").unwrap();
    report(
        &mut state,
        &session,
        TranscriptRecord::Title("Gift card API".into()),
    );
    report(
        &mut state,
        &session,
        TranscriptRecord::AgentText(
            "The redeem endpoint is in. The checkout form is the frontend's own work, so I \
             propose a session for it."
                .into(),
        ),
    );
    let proposal = partitur_core::PeerTool::ProposeSession {
        suggested: partitur_core::Suggested::default(),
        repository: Some(RepositoryId::try_from("frontend").unwrap()),
        title: "Redeem form".into(),
        prompt: "Redeem field in checkout against POST /gift-cards/redeem. Read session \
                 Gift card API for the endpoint's shape."
            .into(),
        base: None,
    };
    deliver_tool(&mut state, session.clone(), proposal);
    end_turn(&mut state, &session);
    let _task = settle_ports(&mut state, &git, &files);
    let _task = update(&mut state, Message::SelectTab(Tab::Session));
    let id = state
        .session
        .proposals
        .keys()
        .map(|(_, proposal)| proposal.clone())
        .next()
        .unwrap();
    for message in [
        ProposalMessage::OpenRow(0),
        ProposalMessage::EditBranch(0, "feat/redeem-form".into()),
    ] {
        let message = SessionMessage::Proposal(id.clone(), message);
        let _task = update(&mut state, Message::Session(message));
    }
    assert_eq!(state.error, None);
    (state, git, files, id, root)
}

/// Renders the card of [`proposed_session`] (`sibling-proposed`), then approves it and lets
/// git make the sibling's worktree, which starts it (`sibling-started`).
fn sibling_screens(state: &mut State, git: &MemoryGit, files: &MemoryFiles, id: &ProposalId) {
    render(state, "sibling-proposed");
    let message = SessionMessage::Proposal(id.clone(), ProposalMessage::Approve);
    let _task = update(state, Message::Session(message));
    let _task = settle_ports(state, git, files);
    assert_eq!(state.error, None);
    render(state, "sibling-started");
}

/// A plain session of the project `gift-cards` that wrote a plan: it asked first where the
/// plan goes, which the user answered with an option, and asks now how to execute it. Its turn
/// is over, so the card's options take clicks.
fn question() -> (State, TempDir) {
    let root = TempDir::new().unwrap();
    let folder = root.path().join("gift-cards");
    fs::create_dir_all(&folder).unwrap();
    let backend = RecordingBackend::new();
    let (mut state, files) = load(&MemoryStore::new(), &backend, &MemoryGit::new());
    let project = partitur_core::testing::open_project(&mut state.app, &files, &folder).unwrap();
    let session = prompted(
        &mut state,
        &backend,
        &project,
        "/superpowers:writing-plans Customers buy a gift card and redeem it at checkout",
    );
    let ask = |state: &mut State, text: &str, options: &[(&str, Option<&str>)]| {
        let question = Question {
            text: text.into(),
            options: options
                .iter()
                .map(|(label, description)| QuestionOption {
                    label: (*label).into(),
                    description: description.map(Into::into),
                })
                .collect(),
        };
        deliver_tool(state, session.clone(), PartiturTool::AskUser(question));
    };
    ask(
        &mut state,
        "Where should the plan go?",
        &[("docs/plans", None), ("plans", None)],
    );
    end_turn(&mut state, &session);
    state
        .app
        .answer_question(session.clone(), "docs/plans")
        .unwrap();
    report(
        &mut state,
        &session,
        TranscriptRecord::AgentText(
            "The plan is in `docs/plans/2026-11-15-gift-cards.md`: six tasks, from the \
             `GiftCard` entity to the redeem field at checkout, each with its tests first."
                .into(),
        ),
    );
    ask(
        &mut state,
        "How should the plan be executed?",
        &[
            (
                "Subagent-driven",
                Some("a fresh subagent per task, with a review between tasks"),
            ),
            (
                "Inline",
                Some("I execute the tasks in this session, with checkpoints for your review"),
            ),
            ("Later", None),
        ],
    );
    end_turn(&mut state, &session);
    let _task = update(&mut state, Message::SelectTab(Tab::Session));
    assert_eq!(state.error, None);
    (state, root)
}

/// A session whose prompt was sent with a screenshot (kept with its preview), a second
/// image that has no preview and a file, answered once.
fn sent_image() -> (State, TempDir) {
    let root = TempDir::new().unwrap();
    let folder = root.path().join("gift-cards");
    fs::create_dir_all(&folder).unwrap();
    let store = MemoryStore::new();
    store.set_attachment_root(root.path().join("attachments"));
    let backend = RecordingBackend::new();
    let (mut state, files) = load(&store, &backend, &MemoryGit::new());
    let project = partitur_core::testing::open_project(&mut state.app, &files, &folder).unwrap();
    let session = state.app.new_session(project, Scope::Project).unwrap();
    attach(&mut state, &backend, &session, "b-image");
    let attachments = store
        .attachment_dir(store.project_of(&session).unwrap(), session.clone())
        .unwrap();
    fs::create_dir_all(&attachments).unwrap();
    let screenshot = image::RgbaImage::from_fn(240, 160, |x, y| {
        // Truncation is intended: a colour channel is a byte.
        #[expect(clippy::cast_possible_truncation)]
        image::Rgba([(x * 255 / 240) as u8, (y * 255 / 160) as u8, 160, 255])
    });
    screenshot.save(attachments.join("1-checkout.png")).unwrap();
    screenshot
        .save(attachments.join("1-checkout.preview.png"))
        .unwrap();
    state
        .app
        .submit_prompt("The redeem field looks wrong, see the screenshot")
        .unwrap();
    report(
        &mut state,
        &session,
        TranscriptRecord::UserAttachments(vec![
            SentAttachment::Image {
                name: "checkout.png".into(),
                copy: "1-checkout.png".into(),
                preview: Some("1-checkout.preview.png".into()),
            },
            SentAttachment::Image {
                name: "huge.png".into(),
                copy: "2-huge.png".into(),
                preview: None,
            },
            SentAttachment::File {
                name: "checkout.rs".into(),
                path: "/work/checkout.rs".into(),
            },
        ]),
    );
    report(
        &mut state,
        &session,
        TranscriptRecord::Title("Fix the redeem field".into()),
    );
    report(
        &mut state,
        &session,
        TranscriptRecord::AgentText(
            "The field validates the code before it is trimmed; I fix that.".into(),
        ),
    );
    end_turn(&mut state, &session);
    let _task = update(&mut state, Message::SelectTab(Tab::Session));
    // The preview is decoded off the update loop; its outcome is fed back here.
    let preview = crate::previews::load(attachments.join("1-checkout.preview.png"));
    let _task = update(&mut state, first_output(preview));
    assert_eq!(state.error, None);
    (state, root)
}

/// A session whose agent drew a diagram with `show_svg`, with the viewer open on it.
fn drawing_svg() -> (State, TempDir) {
    let svg = concat!(
        "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 480 270'>",
        "<g fill='none' stroke='#222' stroke-width='3'>",
        "<rect x='30' y='100' width='120' height='70' rx='8'/>",
        "<rect x='180' y='100' width='120' height='70' rx='8'/>",
        "<rect x='330' y='100' width='120' height='70' rx='8'/>",
        "<path d='M150 135 H180 M300 135 H330'/></g>",
        "<g font-family='sans-serif' font-size='18' text-anchor='middle' fill='#222'>",
        "<text x='90' y='141'>Prompt</text><text x='240' y='141'>Agent</text>",
        "<text x='390' y='141'>Viewer</text></g></svg>"
    );
    let root = TempDir::new().unwrap();
    let folder = root.path().join("gift-cards");
    fs::create_dir_all(&folder).unwrap();
    let backend = RecordingBackend::new();
    let (mut state, files) = load(&MemoryStore::new(), &backend, &MemoryGit::new());
    let project = partitur_core::testing::open_project(&mut state.app, &files, &folder).unwrap();
    let session = state.app.new_session(project, Scope::Project).unwrap();
    attach(&mut state, &backend, &session, "b-drawing");
    state
        .app
        .submit_prompt("Sketch how a prompt reaches the viewer")
        .unwrap();
    report(
        &mut state,
        &session,
        TranscriptRecord::Title("Sketch the prompt flow".into()),
    );
    report(
        &mut state,
        &session,
        TranscriptRecord::ToolCall {
            id: ToolCallId::new("draw-1"),
            title: "mcp__partitur__show_svg".into(),
            kind: ToolKind::Other,
            status: ToolStatus::Completed,
            content: Vec::new(),
            locations: Vec::new(),
            raw_input: Some(serde_json::json!({ "svg": svg }).to_string()),
            call_result: None,
            widget: None,
        },
    );
    report(
        &mut state,
        &session,
        TranscriptRecord::AgentText("Here is the flow, from your prompt to the viewer.".into()),
    );
    end_turn(&mut state, &session);
    let _task = update(&mut state, Message::SelectTab(Tab::Session));
    let drawing = partitur_core::Drawing {
        kind: partitur_core::DrawingKind::Svg,
        markup: svg.into(),
    };
    let task = crate::viewer::show(
        &mut state,
        crate::viewer::shown_for(&partitur_core::ToShow::Drawing(drawing)),
    );
    // The drawing is parsed off the update loop; its outcome is fed back here.
    let _task = update(&mut state, first_output(task));
    assert!(matches!(
        state.viewer,
        Some(crate::viewer::Viewer::Svg { .. })
    ));
    assert_eq!(state.error, None);
    (state, root)
}

/// Has the agent of `session` read a file, show a drawing, a page and a picture, and read on,
/// each of which has a row of its own.
fn show_everything(state: &mut State, session: &SessionId) {
    let call = |id: &str, title: &str, kind, input: Option<serde_json::Value>| {
        TranscriptRecord::ToolCall {
            id: ToolCallId::new(id),
            title: title.into(),
            kind,
            status: ToolStatus::Completed,
            content: Vec::new(),
            locations: Vec::new(),
            raw_input: input.map(|input| input.to_string()),
            call_result: None,
            widget: None,
        }
    };
    let cwd = state.app.session_view().unwrap().cwd;
    for record in [
        call("read-1", "src/checkout.rs", ToolKind::Read, None),
        call(
            "svg-1",
            "mcp__partitur__show_svg",
            ToolKind::Other,
            Some(serde_json::json!({ "svg": "<svg/>" })),
        ),
        call(
            "html-1",
            "mcp__partitur__show_html",
            ToolKind::Other,
            Some(serde_json::json!({ "html": "<p>hi</p>" })),
        ),
        call(
            "image-1",
            "mcp__partitur__show_image",
            ToolKind::Other,
            None,
        ),
        TranscriptRecord::ImageShown(partitur_core::KeptImage {
            path: on_disk(&cwd).join("target/snapshots/checkout-dark.png"),
            copy: "1-checkout-dark.png".into(),
        }),
        call("read-2", "src/gift_card.rs", ToolKind::Read, None),
        TranscriptRecord::AgentText("Each of them opens again with a click.".into()),
    ] {
        report(state, session, record);
    }
}

/// Renders the rows of what an agent showed, in the conversation (`shown-rows`) and in the
/// timeline of an orchestrator whose split was decided (`shown-rows-timeline`).
fn shown_screens() {
    let (mut state, _folder) = drawing_svg();
    state.viewer = None;
    let session = state.app.current_session().unwrap();
    show_everything(&mut state, &session);
    render(&mut state, "shown-rows");

    let mut fixture = crate::test_support::orchestrated();
    fixture.state.tab = Tab::Session;
    show_everything(&mut fixture.state, &fixture.orchestrator);
    render(&mut fixture.state, "shown-rows-timeline");
}

/// The tool call `id` titled `title`, done, with its widget in `slot`.
fn widget_call(id: &str, title: &str, slot: WidgetSlot) -> TranscriptRecord {
    TranscriptRecord::ToolCall {
        id: ToolCallId::new(id),
        title: title.into(),
        kind: ToolKind::Other,
        status: ToolStatus::Completed,
        content: Vec::new(),
        locations: Vec::new(),
        raw_input: None,
        call_result: None,
        widget: Some(slot),
    }
}

/// A picture of a Jira issue card `width` by `height` pixels, as a widget paints it: blocks
/// on a transparent ground, so the frame's panel shows through.
fn issue_card(width: u32, height: u32) -> Vec<u8> {
    let mut rgba = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let pixel: [u8; 4] = match (x * 100 / width, y * 100 / height) {
                (0..=5, 8..=30) => [38, 132, 255, 255],
                (8..=40, 10..=18) => [120, 130, 150, 255],
                (8..=70, 24..=30) => [120, 130, 150, 160],
                (0..=60, 45..=50) | (0..=80, 58..=63) | (0..=45, 71..=76) => [120, 130, 150, 120],
                (85..=99, 10..=24) => [54, 179, 126, 255],
                _ => [0, 0, 0, 0],
            };
            rgba.extend_from_slice(&pixel);
        }
    }
    rgba
}

/// Has the engine paint the issue card as the picture of `view`, so that it is the frame shown.
fn paint_issue_card(state: &mut State, view: ViewId) {
    // The picture comes at twice the view's logical pixels, as on a window of scale 2.
    let (width, height) = (1720, 320);
    let latest = LatestFrame::default();
    latest.put(&partitur_widget_host::testing::premultiplied(
        width,
        height,
        &issue_card(width, height),
    ));
    let _task = deliver_widget(state, WidgetHostEvent::Frame { view, latest });
}

/// A session whose transcript shows a widget in each of its looks: one the engine painted, one
/// whose page is still being read, and one that cannot be shown.
fn widgets() -> (State, TempDir) {
    let root = TempDir::new().unwrap();
    let folder = root.path().join("gift-cards");
    fs::create_dir_all(&folder).unwrap();
    let store = MemoryStore::new();
    let backend = RecordingBackend::new();
    let (mut state, files) = load(&store, &backend, &MemoryGit::new());
    let host = RecordingWidgetHost::new();
    state.widget_host = Box::new(host.clone());
    let project = partitur_core::testing::open_project(&mut state.app, &files, &folder).unwrap();
    let session = state.app.new_session(project, Scope::Project).unwrap();
    attach(&mut state, &backend, &session, "b-widgets");
    let _task = update(&mut state, Message::SelectTab(Tab::Session));
    state
        .app
        .submit_prompt("What is the state of GIFT-42 and its epic?")
        .unwrap();
    report(
        &mut state,
        &session,
        TranscriptRecord::Title("GIFT-42 and its epic".into()),
    );
    report(
        &mut state,
        &session,
        TranscriptRecord::AgentText("I look the issue up in Jira.".into()),
    );
    let page = Widget {
        server: "atlassian".into(),
        uri: "ui://jira/issue".into(),
        html: "<p>GIFT-42</p>".into(),
        meta: "{}".into(),
    };
    report(
        &mut state,
        &session,
        widget_call("w1", "getJiraIssue GIFT-42", WidgetSlot::Ready(page)),
    );
    let view = host
        .calls()
        .iter()
        .find_map(|call| match call {
            WidgetCall::Open { view, .. } => Some(*view),
            _ => None,
        })
        .unwrap();
    // Snapshots are taken at scale 2, which the window tells the widgets.
    let _task = update(&mut state, Message::Rescaled(2.0));
    paint_issue_card(&mut state, view);
    report(
        &mut state,
        &session,
        TranscriptRecord::AgentText("GIFT-42 is in review. Its epic comes next.".into()),
    );
    report(
        &mut state,
        &session,
        widget_call(
            "w2",
            "getJiraIssue GIFT-7",
            WidgetSlot::Loading {
                server: "atlassian".into(),
                uri: "ui://jira/issue".into(),
            },
        ),
    );
    report(
        &mut state,
        &session,
        TranscriptRecord::AgentText("The board's widget is not there.".into()),
    );
    report(
        &mut state,
        &session,
        widget_call(
            "w3",
            "getJiraBoard GIFT",
            WidgetSlot::Failed {
                server: "atlassian".into(),
                uri: "ui://jira/board".into(),
                error: "resource not found".into(),
            },
        ),
    );
    assert_eq!(state.error, None);
    (state, root)
}

/// Cancels the open question of the current session of [`question`], so the transcript ends
/// in two closed cards: the answered one and the cancelled one.
fn cancel_question(state: &mut State) {
    let session = state.app.current_session().unwrap();
    state.app.cancel_question(session).unwrap();
}

/// Renders the card of [`proposed_split`] once git has described the children's
/// repositories (`orchestrator-split`), with every child's form open
/// (`split-branches`) and while the approval of the split as proposed waits for git
/// (`split-approving`); then lets git make the children's worktrees, which starts them.
fn split_screens(state: &mut State, git: &MemoryGit, files: &MemoryFiles) {
    let _task = settle_ports(state, git, files);
    render(state, "orchestrator-split");
    let proposal = state
        .session
        .proposals
        .keys()
        .map(|(_, proposal)| proposal.clone())
        .next()
        .unwrap();
    let on_card = |state: &mut State, message: ProposalMessage| {
        let message = SessionMessage::Proposal(proposal.clone(), message);
        let _task = update(state, Message::Session(message));
    };
    on_card(state, ProposalMessage::ToggleEditAll);
    render(state, "split-branches");
    on_card(state, ProposalMessage::Approve);
    render(state, "split-approving");
    let _task = settle_ports(state, git, files);
    assert_eq!(state.error, None);
}

/// Renders the settings' page of the hosts: one that is connected and one that is not, whose row is
/// unfolded (`settings-hosts`), and the form of a new host (`settings-hosts-adding`).
fn host_screens() {
    let send = |state: &mut State, message: HostMessage| {
        let message = crate::settings_sheet::SettingsMessage::Host(message);
        let _task = update(state, Message::Settings(message));
    };
    let hosts = [("host", "host.lan"), ("server", "10.0.0.7:7411")];
    let (the_host, server) = (host("host"), host("server"));
    let mut page = host_settings(plain(), &hosts);
    let app = &mut page.plain.state.app;
    let facts = HostFacts {
        config_error: None,
        home: None,
        temp_dirs: Vec::new(),
        backends: app.backends().to_vec(),
        default: app.default_backend().clone(),
    };
    connect_host(app, &page.links, &the_host, facts);
    app.connect_host(&server);
    let lost = HostEvent::Lost {
        link: page.links.link(&server).unwrap(),
        host: server.clone(),
        reason:
            "server does not answer at 10.0.0.7:7411; check that \"partitur serve\" runs there \
                 and that UDP port 7411 is reachable"
                .into(),
    };
    app.apply_host_event(lost);
    send(&mut page.plain.state, HostMessage::Expand(Some(server)));
    render(&mut page.plain.state, "settings-hosts");

    let state = &mut page.plain.state;
    send(state, HostMessage::Expand(None));
    send(state, HostMessage::Add);
    for (part, value) in [(HostPart::Name, "attic"), (HostPart::Address, "attic.lan")] {
        send(state, HostMessage::Edit(HostKey::New, part, value.into()));
    }
    let code = TypedCode::new("7KQ2-MX4D");
    send(state, HostMessage::Code(HostKey::New, code));
    render(state, "settings-hosts-adding");
}

/// Renders the tree with a project on a host that is not connected, whose reason is shown
/// (`projects-host-away`), a session there (`session-host-away`), the sheet of a new one
/// (`new-session-host-away`) and the one that deletes it (`delete-host-away`).
fn away_screens() {
    let (mut on, session) = session_on_host(Folder::Worktree);
    let reason = "host does not answer at host.lan:7411; check that \"partitur serve\" runs there and \
                  that UDP port 7411 is reachable";
    on.lose(reason);
    let state = &mut on.state;
    render(state, "session-host-away");
    state.tab = Tab::Projects;
    let project = state.app.tree().projects[0].id.clone();
    let send = |state: &mut State, message| {
        let _task = update(state, Message::Projects(message));
    };
    // The cursor's row is drawn on the selection colour, not dimmed.
    state.projects.cursor = None;
    send(state, ProjectsMessage::ToggleHost(project.clone()));
    render(state, "projects-host-away");
    send(state, ProjectsMessage::NewSession(project, Scope::Project));
    render(state, "new-session-host-away");
    let _task = update(state, Message::NewSession(NewSessionMessage::Cancel));
    send(state, ProjectsMessage::Delete(session));
    render(state, "delete-host-away");
}

/// Renders the question before quitting while a session on a host is in a turn (`quit`).
fn quit_screen() {
    let (mut on, _) = session_on_host(Folder::Worktree);
    on.state.app.submit_prompt("Go on").unwrap();
    on.settle();
    let _task = update(
        &mut on.state,
        Message::Window(crate::chrome::WindowAction::Close),
    );
    render(&mut on.state, "quit");
}

/// Renders the tree of a window without projects while it offers the machines to open a folder on
/// (`open-machines`), and the sheet that lists the folders of a host (`open-on-host`).
fn open_screens() {
    let mut on = on_host();
    let home = at_host("host", "/home/host");
    let projects = ["ProjectsApp", "backup", "partitur", "shop", "website"];
    for name in projects {
        let folder = home.join("Development").join(name);
        on.files.add_folder(&folder);
        if name != "backup" {
            on.files.add_folder(folder.join(".git"));
        }
    }
    let toggle = Message::Projects(ProjectsMessage::ToggleMachines);
    let _task = update(&mut on.state, toggle);
    render(&mut on.state, "open-machines");

    let open = Message::Projects(ProjectsMessage::OpenOn(host("host")));
    let _task = update(&mut on.state, open);
    on.connect();
    on.settle();
    let enter = OpenMessage::Enter(home.join("Development"));
    let _task = update(&mut on.state, Message::Open(enter));
    on.settle();
    render(&mut on.state, "open-on-host");
}

/// Renders the card of an orchestrator's proposed settings for its child in `api`, which is in
/// its turn: the agent of the child lists its models, and the orchestrator suggests another
/// backend and reviews at the end (`settings-proposed`), with the row open (`settings-row`);
/// then approves it (`settings-approved`).
fn settings_screens() {
    let mut fixture = crate::test_support::orchestrated_on_two_backends();
    let child = fixture.child.clone();
    report(&mut fixture.state, &child, pickers());
    let suggested = partitur_core::Suggested {
        backend: Some("claude-work".into()),
        review: Some(partitur_core::ReviewMode::AtEnd),
        ..partitur_core::Suggested::default()
    };
    deliver_tool(
        &mut fixture.state,
        fixture.orchestrator.clone(),
        OrchestratorTool::ConfigureChildren(vec![partitur_core::ProposedSettings {
            child,
            suggested,
        }]),
    );
    fixture.state.tab = Tab::Session;
    assert_eq!(fixture.state.error, None);
    let id = fixture
        .state
        .session
        .settings
        .keys()
        .map(|(_, id)| id.clone())
        .next()
        .unwrap();
    render(&mut fixture.state, "settings-proposed");
    let on_card = |state: &mut State, message: SettingsMessage| {
        let message = SessionMessage::Settings(id.clone(), message);
        let _task = update(state, Message::Session(message));
    };
    on_card(&mut fixture.state, SettingsMessage::OpenRow(0));
    render(&mut fixture.state, "settings-row");
    on_card(&mut fixture.state, SettingsMessage::Approve);
    assert_eq!(fixture.state.error, None);
    render(&mut fixture.state, "settings-approved");
}

/// Carries [`split_screens`] on: the child in `backend` reports its API back and is idle,
/// and the orchestrator says what it does next and prompts the child in `frontend`, which
/// still runs, before its own turn ends.
fn carry_on(state: &mut State, backend: &RecordingBackend, orchestrator: &SessionId) {
    // The view model lists the newest child first: `frontend`, then `backend`.
    let children: Vec<SessionId> = state
        .app
        .session_view()
        .unwrap()
        .children
        .iter()
        .map(|child| child.id.clone())
        .collect();
    let [frontend, api] = children.as_slice() else {
        panic!("the split starts two children");
    };
    for child in [api, frontend] {
        attach(state, backend, child, &child.to_string());
    }
    // The news that its children started was a turn of the orchestrator.
    end_turn(state, orchestrator);

    report(
        state,
        api,
        TranscriptRecord::AgentText(
            "POST /gift-cards/{code}/redeem → 200 {balanceCents, currency}\n\
             GET /gift-cards/{code} → 200 | 404\n\
             Tests green · migration Version20261109 added"
                .into(),
        ),
    );
    report(
        state,
        api,
        TranscriptRecord::Usage {
            used: 31_800,
            size: 200_000,
        },
    );
    end_turn(state, api);

    // The result started the orchestrator's next turn.
    report(
        state,
        orchestrator,
        TranscriptRecord::AgentText(
            "Filled the API shape into frontend's brief and started it. No question for you."
                .into(),
        ),
    );
    deliver_tool(
        state,
        orchestrator.clone(),
        OrchestratorTool::SendToChild {
            child: frontend.clone(),
            prompt: "Redeem field in checkout calls the redeem endpoint; show balance \
                     formatted in the shop's currency and the remaining amount after the \
                     order."
                .into(),
            decision: None,
        },
    );
    report(
        state,
        orchestrator,
        TranscriptRecord::Usage {
            used: 19_400,
            size: 200_000,
        },
    );
    end_turn(state, orchestrator);
    report(
        state,
        frontend,
        TranscriptRecord::Usage {
            used: 18_200,
            size: 200_000,
        },
    );
    assert_eq!(state.error, None);
}

/// Renders the search panel over the Projects tab of [`two_projects`] with the query
/// `gift card`, which three titles match: first while the conversations are searched and older
/// sessions are still indexed (`jump-searching`), then with the answer, in which `Add gift
/// cards` and two sessions whose titles do not match were found, once every session is indexed
/// (`jump`). The panel is closed after.
fn search_screens(state: &mut State) {
    for message in [JumpMessage::Open, JumpMessage::Query("gift card".into())] {
        let _task = update(state, Message::Jump(message));
    }
    render(state, "jump-searching");
    let hit = |title: &str, snippet: &str| SearchHit {
        session: titled(state, title),
        rank: HitRank {
            tier: MatchTier::Phrase,
            typos: false,
            in_prompt: true,
        },
        snippet: snippet.into(),
    };
    let hits = vec![
        hit(
            "Add gift cards",
            "add gift cards to the shop: a customer buys a card and redeems it at checkout…",
        ),
        hit(
            "Fix checkout 500",
            "…checkout answers 500 when a gift card covers the whole order and the total is 0…",
        ),
        hit(
            "Order totals",
            "…the order total has to subtract the gift card balance before the tax is added…",
        ),
    ];
    let request = state.jump.as_ref().unwrap().request.unwrap();
    let _task = update(state, Message::Search(SearchEvent::Found { request, hits }));
    let _task = update(
        state,
        Message::Store(partitur_core::StoreEvent::SearchIndexed),
    );
    render(state, "jump");
    let _task = update(state, Message::Jump(JumpMessage::Close));
}

/// The live or archived session of `state` titled `title`.
fn titled(state: &State, title: &str) -> SessionId {
    fn find(sessions: &[partitur_core::SessionNode], title: &str) -> Option<SessionId> {
        sessions.iter().find_map(|session| {
            (session.title == title)
                .then(|| session.id.clone())
                .or_else(|| find(&session.children, title))
        })
    }
    state
        .app
        .tree()
        .projects
        .iter()
        .find_map(|project| {
            find(&project.sessions, title).or_else(|| find(&project.archived, title))
        })
        .unwrap()
}

/// Renders archiving and deleting over the state of [`two_projects`]: `Rename config keys`
/// is archived in `taffle`, whose archived sessions are shown, and the cursor is on the idle
/// orchestrator `Fix checkout 500`, whose row shows the action strip, while the pointer is
/// over the archived row, which shows its own (`archive-tree`); then
/// the archive sheet for that orchestrator (`archive-sheet`), the archived session on the
/// Session tab (`archived-session`) and the search panel listing archived sessions too
/// (`jump-archived`).
fn archive_screens(state: &mut State) {
    let renamed = titled(state, "Rename config keys");
    let checkout = titled(state, "Fix checkout 500");
    state.app.archive(renamed.clone()).unwrap();
    let taffle = state.app.tree().projects[1].id.clone();
    state.projects.archived_open.insert(taffle);
    state.projects.cursor = Some(checkout.clone());
    state.projects.hovered = Some(renamed.clone());
    render(state, "archive-tree");
    state.projects.hovered = None;

    let _task = update(
        state,
        Message::Projects(ProjectsMessage::Archive(checkout.clone())),
    );
    render(state, "archive-sheet");
    let _task = update(state, Message::Confirm(ConfirmMessage::Cancel));

    let _task = update(state, crate::app::Message::SelectSession(renamed));
    render(state, "archived-session");

    let _task = update(state, Message::SelectTab(Tab::Projects));
    for message in [JumpMessage::Open, JumpMessage::IncludeArchived(true)] {
        let _task = update(state, Message::Jump(message));
    }
    render(state, "jump-archived");
    let _task = update(state, Message::Jump(JumpMessage::Close));
    assert_eq!(state.error, None);
}

/// Renders the delete sheet for the orchestrator of [`carry_on`], whose children work in
/// worktrees, before git has answered (`delete-sheet-checking`) and once it has
/// (`delete-sheet`); the worktree of the child in `backend` has three uncommitted files and
/// neither branch is merged. Cancelling leaves everything in place.
fn delete_screens(
    state: &mut State,
    git: &MemoryGit,
    files: &MemoryFiles,
    orchestrator: &SessionId,
) {
    let backend = state.app.tree().projects[0].root.join("backend");
    let worktree = git.repository(&backend).unwrap().worktrees[1].path.clone();
    git.set_changes(&worktree, 3);
    let _task = update(
        state,
        Message::Projects(ProjectsMessage::Delete(orchestrator.clone())),
    );
    render(state, "delete-sheet-checking");
    let _task = settle_ports(state, git, files);
    render(state, "delete-sheet");
    let _task = update(state, Message::Confirm(ConfirmMessage::Cancel));
    assert_eq!(state.error, None);
}

/// Answers the latest warm-up `backend` was asked for with [`picker_options`].
fn warm_up(state: &mut State, backend: &RecordingBackend) {
    let (request, session) = backend
        .calls()
        .iter()
        .filter_map(Call::as_new_session)
        .map(|(request, session, _)| (request, session.clone()))
        .next_back()
        .unwrap();
    deliver(
        state,
        BackendEvent::SessionCreated {
            request,
            session,
            backend_session: BackendSessionId::new("b-warm"),
            config: picker_options(),
        },
    );
}

/// Feeds each of `messages` to the new-session sheet.
fn on_sheet(state: &mut State, messages: impl IntoIterator<Item = NewSessionMessage>) {
    for message in messages {
        let _task = update(state, Message::NewSession(message));
    }
}

/// Renders the new-session sheet over the state of [`two_projects`]. For the repository
/// `backend` of `shop-app`: in Worktree mode with `feat/login-retry` typed while its agent
/// starts and git has not described the repository yet (`new-session-loading`), once both
/// have answered (`new-session-worktree`) and after Create while git makes the worktree
/// (`new-session-creating`); then, opened afresh, in Checked-out mode
/// (`new-session-checked-out`). Last, for the whole project, an orchestrator, once its agent
/// and git have answered (`new-session-sheet`). Cancelling each leaves nothing behind.
fn new_session_screens(
    state: &mut State,
    backend: &RecordingBackend,
    git: &MemoryGit,
    files: &MemoryFiles,
) {
    let shop = state.app.tree().projects[0].id.clone();
    let repository = Scope::Repository(RepositoryId::try_from("backend").unwrap());
    let open = |state: &mut State, scope: Scope| {
        let _task = update(
            state,
            Message::Projects(ProjectsMessage::NewSession(shop.clone(), scope)),
        );
    };

    open(state, repository.clone());
    on_sheet(
        state,
        [
            NewSessionMessage::Folder(Folder::Worktree),
            NewSessionMessage::Branch("feat/login-retry".into()),
        ],
    );
    render(state, "new-session-loading");

    warm_up(state, backend);
    let _task = settle_ports(state, git, files);
    render(state, "new-session-worktree");

    on_sheet(state, [NewSessionMessage::Create]);
    render(state, "new-session-creating");
    on_sheet(state, [NewSessionMessage::Cancel]);
    let _task = settle_ports(state, git, files);

    open(state, repository);
    warm_up(state, backend);
    let _task = settle_ports(state, git, files);
    render(state, "new-session-checked-out");
    on_sheet(state, [NewSessionMessage::Cancel]);

    open(state, Scope::Project);
    warm_up(state, backend);
    let _task = settle_ports(state, git, files);
    render(state, "new-session-sheet");

    on_sheet(state, [NewSessionMessage::Cancel]);
    assert_eq!(state.app.draft(), None);
    assert_eq!(state.error, None);
}

/// A line of a diff.
fn diff_line(kind: LineKind, old: Option<u32>, new: Option<u32>, text: &str) -> DiffLine {
    DiffLine {
        kind,
        old,
        new,
        text: text.to_owned(),
    }
}

/// A file of a diff with one hunk of `lines` under `header`.
fn diff_file(path: &str, status: FileStatus, header: &str, lines: Vec<DiffLine>) -> FileDiff {
    let added = lines.iter().filter(|l| l.kind == LineKind::Added).count();
    let removed = lines.iter().filter(|l| l.kind == LineKind::Removed).count();
    FileDiff {
        path: path.to_owned(),
        old_path: None,
        status,
        binary: false,
        hunks: vec![Hunk {
            header: header.to_owned(),
            lines,
        }],
        added,
        removed,
    }
}

/// The lines of a hunk, each written after its mark: ` `, `-` or `+`. The hunk starts at line
/// `old` of the old file and line `new` of the new one.
fn hunk_lines(mut old: u32, mut new: u32, lines: &[&str]) -> Vec<DiffLine> {
    let step = |number: &mut u32| {
        *number += 1;
        Some(*number - 1)
    };
    lines
        .iter()
        .map(|line| {
            let (mark, text) = line.split_at(1);
            match mark {
                "-" => diff_line(LineKind::Removed, step(&mut old), None, text),
                "+" => diff_line(LineKind::Added, None, step(&mut new), text),
                _ => diff_line(LineKind::Context, step(&mut old), step(&mut new), text),
            }
        })
        .collect()
}

/// A diff of two files, one with a line longer than the pane.
fn review_diff() -> Diff {
    let client = [
        "     pub async fn send(&self, request: Request) -> Result<Response, Failure> {",
        "-        self.http.execute(request).await.map_err(Failure::from)",
        "+        let mut attempt = 1;",
        "+        loop {",
        "+            let outcome = self.http.execute(request.clone()).await.map_err(|error| Failure::Transport { attempt, error });",
        "+            match outcome {",
        "+                Err(failure) if retry::again(&failure, attempt) => {",
        "+                    self.clock.sleep(retry::pause(attempt)).await;",
        "+                    attempt += 1;",
        "+                }",
        "+                outcome => return outcome,",
        "+            }",
        "+        }",
        "     }",
    ];
    let retry = [
        "+/// How often a request is sent before its failure is reported.",
        "+const ATTEMPTS: u32 = 3;",
        "+",
        "+/// Whether a request that failed on this `attempt` is sent once more.",
        "+pub fn again(failure: &Failure, attempt: u32) -> bool {",
        "+    failure.is_transient() && attempt < ATTEMPTS",
        "+}",
    ];
    Diff {
        files: vec![
            diff_file(
                "src/client.rs",
                FileStatus::Modified,
                "@@ -118,3 +118,13 @@",
                hunk_lines(118, 118, &client),
            ),
            diff_file(
                "src/retry.rs",
                FileStatus::Added,
                "@@ -0,0 +1,7 @@",
                hunk_lines(0, 1, &retry),
            ),
        ],
    }
}

/// Answers the load of the review of `fixture`'s child that runs from `from` to `to`.
fn answer_review(fixture: &mut Orchestrated, from: &str, to: &str) {
    let commit = |sha: &str, subject: &str| CommitInfo {
        sha: sha.to_owned(),
        subject: subject.to_owned(),
        body: String::new(),
        author: "Ada".to_owned(),
        time: 0,
    };
    let folder = fixture.child_folder.clone();
    fixture.git.set_log(
        &folder,
        from,
        to,
        vec![
            commit("c3d4e5f6a7b8", "feat: add the retry loop"),
            CommitInfo {
                body: "The loop gave up after one try.\n\nCount every attempt and stop at three."
                    .to_owned(),
                ..commit(to, "fix: count the attempts")
            },
        ],
    );
    fixture.git.set_diff(&folder, Some(from), to, review_diff());
    let _task = settle_git(&mut fixture.state, &fixture.git);
}

/// The Review tab of a child with an open review, its commits and diff loaded.
fn review_open() -> Orchestrated {
    let mut fixture = reviewed();
    let title = TranscriptRecord::Title("Survive a flaky network".into());
    let orchestrator = fixture.orchestrator.clone();
    report(&mut fixture.state, &orchestrator, title);
    let _task = update(&mut fixture.state, Message::SelectTab(Tab::Review));
    answer_review(&mut fixture, START, HEAD);
    assert_eq!(fixture.state.tab, Tab::Review);
    fixture
}

/// The Review tab after the user asked for changes and the child asked again: the second
/// review is open, with the switch between its round and everything since the last approval
/// and the picker of the session's reviews, and shows its last commit alone under its message.
fn review_changes() -> Orchestrated {
    let mut fixture = review_open();
    let (child, folder) = (fixture.child.clone(), fixture.child_folder.clone());
    fixture
        .state
        .app
        .submit_prompt("Changes after review: count the attempts too")
        .unwrap();
    let next = "0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c";
    fixture.git.set_head(&folder, next);
    fixture.git.set_merge_base(&folder, HEAD, "HEAD", HEAD);
    deliver_tool(
        &mut fixture.state,
        child.clone(),
        PartiturTool::RequestReview {
            summary: "Counted the attempts too.".into(),
        },
    );
    let _task = settle_git(&mut fixture.state, &fixture.git);
    end_turn(&mut fixture.state, &child);
    answer_review(&mut fixture, HEAD, next);
    assert_eq!(fixture.state.app.review_view().unwrap().number, 2);
    // Its last commit is picked, so its whole message leads the diff.
    let picked = ReviewScope::Commit(next.to_owned());
    let _task = update(
        &mut fixture.state,
        Message::Review(ReviewMessage::Scope(picked)),
    );
    let from = format!("{next}^");
    fixture
        .git
        .set_diff(&folder, Some(&from), next, review_diff());
    let _task = settle_git(&mut fixture.state, &fixture.git);
    fixture
}

/// Walks every screen, handing each to [`render`].
fn every_screen() {
    let (mut projects, backend, git, files, _folder) = two_projects();
    render(&mut projects, "projects");

    // The toolbar's pill for a newer release, which the user then dismisses.
    projects.app.set_updates(
        Box::new(partitur_core::testing::RecordingUpdates::new()),
        partitur_core::Version::new(0, 6, 0),
    );
    let _task = update(
        &mut projects,
        Message::Updates(partitur_core::UpdatesEvent::Latest(
            partitur_core::Release {
                version: partitur_core::Version::new(0, 7, 0),
                url: "https://example.test/releases/0.7.0".into(),
            },
        )),
    );
    render(&mut projects, "toolbar-update");
    let _task = update(&mut projects, Message::DismissUpdate);

    search_screens(&mut projects);
    archive_screens(&mut projects);
    new_session_screens(&mut projects, &backend, &git, &files);

    let (mut session, _folder) = child_session();
    render(&mut session, "session");

    // The Env tab of the same child: it has instruction files, a brief and a usage.
    let _task = update(&mut session, Message::SelectTab(Tab::Env));
    render(&mut session, "env");

    let (mut checked, _folder) = checked_commands();
    render(&mut checked, "session-checked-commands");

    let (mut sent, _folder) = sent_image();
    render(&mut sent, "session-image");

    let (mut drawing, _folder) = drawing_svg();
    render(&mut drawing, "drawing-svg");
    shown_screens();

    let (mut widgets, _folder) = widgets();
    render(&mut widgets, "session-widget");

    let (mut flow, _folder) = superpowers();
    render(&mut flow, "flow-session");
    let (mut spec, _folder) = plan_gate();
    render(&mut spec, "flow-spec");
    let (mut tree, _folder) = flow_projects();
    render(&mut tree, "flow-projects");
    let (mut bmad, child, _folder) = bmad_run();
    render(&mut bmad, "flow-bmad-run");
    bmad_child(&mut bmad, &child);
    render(&mut bmad, "flow-bmad-child");

    let (mut split, backend, git, files, orchestrator, _folder) = proposed_split();
    split_screens(&mut split, &git, &files);

    let (mut sibling, sibling_git, sibling_files, id, _folder) = proposed_session();
    sibling_screens(&mut sibling, &sibling_git, &sibling_files, &id);

    settings_screens();
    host_screens();
    away_screens();
    quit_screen();
    open_screens();

    let mut review = review_open();
    render(&mut review.state, "review-open");
    let mut changes = review_changes();
    render(&mut changes.state, "review-changes");

    let (mut asked, _folder) = question();
    render(&mut asked, "question");
    cancel_question(&mut asked);
    render(&mut asked, "question-closed");

    carry_on(&mut split, &backend, &orchestrator);
    render(&mut split, "orchestrator-running");
    delete_screens(&mut split, &git, &files, &orchestrator);
}

#[test]
#[ignore = "writes PNG files for checking the interface by eye"]
fn the_tabs_in_both_themes() {
    every_screen();
}

#[test]
fn every_snapshot_fixture_reaches_its_state() {
    WRITE.set(false);
    every_screen();
}
