// This test writes what it renders under `target/prompts/` and reads `docs/prompts/`, which the
// crate's `clippy.toml` otherwise bans.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::disallowed_methods
)]

//! Renders `docs/prompts/`: what a plain session, an orchestrator and a child receive from
//! Partitur, every tool as it is listed, and the command checker's prompt.
//!
//! One scenario drives [`App`] through its public entry points over the fakes of
//! `partitur_core::testing`. The files are written from what the backend port received: the
//! setup each session was opened with and every prompt. The tool guide and the listing come from
//! the functions the tool server calls. So a rendered file cannot differ from what core sends.
//!
//! The sample is the project `shop` at `/home/u/shop` with the repositories `api`, whose
//! `AGENTS.md` is one line, and `web`, which has none. The user approves every card as it
//! starts. Session ids are random, so each is replaced by its name in the sample, and a path
//! below the sample's root is written with `/` wherever the app joined it, so the files are the
//! same on Linux, macOS and Windows. A schema is written with the keys of every object in
//! alphabetical order, so the files are the same whichever crates this one is built with.
//!
//! The test writes every file under `target/prompts/` and then fails when one differs from its
//! copy under `docs/prompts/`, naming the file to copy over. No line of it depends on the
//! outcome, so every line runs on every run.

use std::fs;
use std::path::Path;

use partitur_core::testing::{
    Call, FixedClock, MemoryFiles, MemoryGit, MemoryStore, RecordingBackend, RecordingReply,
    apply_files, apply_store, at, open_project, repo_info, settle as settle_git, single_claude,
};
use partitur_core::tools::{ListedTool, listing};
use partitur_core::{
    AgentUpdate, AllowedCommands, App, Approval, BackendEvent, BackendSessionId, BranchChoice,
    CheckFacts, CheckReason, Created, Entry, GateDecision, GlobalSettings, ModuleEvent,
    OrchestratorTool, PartiturTool, PeerTool, PlannedTask, ProjectId, PromptContent, ProposalId,
    ProposedChild, ProposedSettings, Question, QuestionOption, Rejection, RepositoryId, ReviewMode,
    Scope, SessionId, SessionTool, SplitDraft, StopReason, Suggested, SuperpowersV7Event,
    TitleSource, ToolCall, ToolNotes, ToolRole, check_prompt, passes, system_text, tool_guide,
};
use serde_json::Value;

/// The sample project's folder.
const ROOT: &str = "/home/u/shop";

/// The roles that are offered tools, each with the name it goes by in the files.
const ROLES: [(ToolRole, &str); 3] = [
    (ToolRole::Plain, "plain"),
    (ToolRole::Orchestrator, "orchestrator"),
    (ToolRole::Child, "child"),
];

/// The app of the sample with the fakes it runs over.
struct Run {
    app: App,
    backend: RecordingBackend,
    store: MemoryStore,
    git: MemoryGit,
    files: MemoryFiles,
    notes: ToolNotes,
    project: ProjectId,
}

/// The sessions of the sample, in the order they were created.
struct Sessions {
    /// The plain session in `api`.
    plain: SessionId,
    /// The session the plain one proposed.
    proposed: SessionId,
    /// The orchestrator of the project.
    orchestrator: SessionId,
    /// The orchestrator's child in `api`.
    api: SessionId,
    /// The orchestrator's child in `web`.
    web: SessionId,
}

/// The project `shop` opened in an app over the fakes: `api` with its `AGENTS.md` and `web`
/// without one, each with `main` checked out.
fn sample() -> Run {
    let files = MemoryFiles::new();
    files.add_folder(format!("{ROOT}/api/.git"));
    files.add_file(
        format!("{ROOT}/api/AGENTS.md"),
        "Rust HTTP API of the shop\n",
    );
    files.add_folder(format!("{ROOT}/web/.git"));
    let git = MemoryGit::new();
    for name in ["api", "web"] {
        let folder = format!("{ROOT}/{name}");
        git.add_repository(
            folder.as_str(),
            repo_info(folder.as_str(), "main", &["main"], &[]),
        );
        git.set_head(folder.as_str(), "4f2a9c1");
    }
    let (backend, store) = (RecordingBackend::new(), MemoryStore::new());
    let (backends, default) = single_claude();
    let mut app = App::load(
        Box::new(backend.clone()),
        Box::new(store.clone()),
        Box::new(store.clone()),
        Box::new(git.clone()),
        Box::new(files.clone()),
        backends,
        default,
        GlobalSettings::default(),
        Box::new(FixedClock::default()),
    )
    .unwrap();
    let notes = ToolNotes::default();
    app.set_tool_notes(notes.clone());
    let project = open_project(&mut app, &files, ROOT).unwrap();
    Run {
        app,
        backend,
        store,
        git,
        files,
        notes,
        project,
    }
}

/// Lets the store, the files port and git answer what the app asked of them, and what it asks
/// on their answers.
fn settle(run: &mut Run) {
    for _ in 0..3 {
        let mut errors = apply_store(&mut run.app, &run.store);
        errors.extend(apply_files(&mut run.app, &run.files));
        errors.extend(settle_git(&mut run.app, &run.git));
        assert!(errors.is_empty(), "{errors:?}");
    }
    assert_eq!((run.files.waiting(), run.git.waiting()), (0, 0));
}

/// The sessions the backend was asked to create, oldest first.
fn created(backend: &RecordingBackend) -> Vec<SessionId> {
    let calls = backend.calls();
    let sessions = calls.iter().filter_map(Call::as_new_session);
    sessions.map(|(_, session, _)| session.clone()).collect()
}

/// Lets the agent of `session` start: answers the request that asked for it.
fn attach(run: &mut Run, session: &SessionId) {
    let calls = run.backend.calls();
    let mut requests = calls.iter().filter_map(Call::as_new_session);
    let (request, _, _) = requests.find(|(_, asked, _)| *asked == session).unwrap();
    let started = BackendEvent::SessionCreated {
        request,
        session: session.clone(),
        backend_session: BackendSessionId::new(format!("agent-{session}")),
        config: Vec::new(),
    };
    run.app.apply_event(started).unwrap();
    settle(run);
}

/// Lets the user type `text` to `session`.
fn prompt(run: &mut Run, session: &SessionId, text: &str) {
    run.app.select_session(session.clone()).unwrap();
    run.app.submit_prompt(text).unwrap();
    settle(run);
}

/// Lets the agent of `session` call `tool`, which the app answers without an error.
fn call(run: &mut Run, session: &SessionId, tool: impl Into<PartiturTool>) {
    let reply = RecordingReply::new();
    let call = ToolCall {
        session: session.clone(),
        tool: tool.into(),
        reply: reply.clone(),
    };
    run.app.call_tool(call).unwrap();
    settle(run);
    let answers = reply.answers();
    assert!(matches!(answers.as_slice(), [Ok(_)]), "{answers:?}");
}

/// Lets the agent of `session` report `update`.
fn report(run: &mut Run, session: &SessionId, update: AgentUpdate) {
    let event = BackendEvent::Update {
        session: session.clone(),
        update,
    };
    run.app.apply_event(event).unwrap();
    settle(run);
}

/// Lets the agent of `session` write `text`.
fn say(run: &mut Run, session: &SessionId, text: &str) {
    report(run, session, AgentUpdate::AgentText(text.into()));
}

/// Lets the agent of `session` end its turn.
fn end_turn(run: &mut Run, session: &SessionId) {
    report(run, session, AgentUpdate::TurnEnded(StopReason::EndTurn));
}

/// Lets the orchestrator call `send_to_child` for `child` with `text` and `decision`.
fn send(
    run: &mut Run,
    orchestrator: &SessionId,
    child: &SessionId,
    text: &str,
    decision: Option<GateDecision>,
) {
    let tool = OrchestratorTool::SendToChild {
        child: child.clone(),
        prompt: text.into(),
        decision,
    };
    call(run, orchestrator, tool);
}

/// The proposal `session` waits for the user's decision on: its id, and the sessions it
/// proposes, which are none for a proposal of settings.
fn undecided(run: &mut Run, session: &SessionId) -> (ProposalId, Vec<ProposedChild>) {
    run.app.select_session(session.clone()).unwrap();
    settle(run);
    let mut found = Vec::new();
    for entry in run.app.session_view().unwrap().entries {
        if let Entry::Proposal {
            id,
            children,
            decision: None,
        } = entry
        {
            found.push((id.clone(), children.clone()));
        }
        if let Entry::Settings {
            id, decision: None, ..
        } = entry
        {
            found.push((id.clone(), Vec::new()));
        }
    }
    assert_eq!(found.len(), 1);
    found.remove(0)
}

/// Lets the user approve the proposal `session` waits on as its card starts, and the agents of
/// the sessions it starts start; returns those sessions in order.
fn approve(run: &mut Run, session: &SessionId) -> Vec<SessionId> {
    let (id, children) = undecided(run, session);
    let start = |child: &ProposedChild| run.app.proposal_start(session, child).unwrap();
    let card = SplitDraft::from_entry(&children, false, |_| BranchChoice::default(), start);
    let before = created(&run.backend).len();
    let approval = run
        .app
        .approve_proposal(session.clone(), id, card.choices());
    let started = created(&run.backend).split_off(before);
    assert_eq!(approval.unwrap(), Approval::Started(started.clone()));
    for child in &started {
        attach(run, child);
    }
    started
}

/// What a proposal suggests that asks for nothing but the review mode `review`.
fn reviewed(review: ReviewMode) -> Suggested {
    Suggested {
        review: Some(review),
        ..Suggested::default()
    }
}

/// A session proposed in `repository` with `title` and the prompt `text`.
fn proposed(repository: &str, title: &str, text: &str) -> ProposedChild {
    ProposedChild {
        suggested: Suggested::default(),
        repository: RepositoryId::try_from(repository).unwrap(),
        prompt: text.into(),
        title: title.into(),
        title_source: TitleSource::Given,
        base: None,
    }
}

/// Steps 1 and 2 of the sample: a plain session in `api`, reviewed after each unit, which
/// proposes a session to be reviewed at the end, which the user approves. Returns the two.
fn plain_sessions(run: &mut Run) -> (SessionId, SessionId) {
    let api = RepositoryId::try_from("api").unwrap();
    let scope = Scope::Repository(api.clone());
    run.app.prepare_session(run.project.clone(), scope).unwrap();
    let warm = created(&run.backend).pop().unwrap();
    settle(run);
    attach(run, &warm);
    run.app.draft_review(ReviewMode::EachUnit).unwrap();
    let sheet = run.app.create_from_draft().unwrap();
    let plain = run.app.current_session().unwrap();
    assert_eq!(sheet, Created::Session(plain.clone()));
    settle(run);
    run.app
        .rename_session(plain.clone(), "Health check")
        .unwrap();
    prompt(run, &plain, "Add a health check to the api.");

    let sibling = PeerTool::ProposeSession {
        repository: Some(api),
        title: "Document the health check".into(),
        prompt: "Document the health check in the README.".into(),
        base: None,
        suggested: reviewed(ReviewMode::AtEnd),
    };
    call(run, &plain, sibling);
    end_turn(run, &plain);
    let started = approve(run, &plain);
    assert_eq!(started.len(), 1);
    (plain, started[0].clone())
}

/// The report with which the child in `api` asks for the approval of its plan of four tasks.
fn plan_approval() -> ModuleEvent {
    let titles = [
        "Add the order type",
        "Add POST /orders",
        "Validate the order",
        "Document the endpoint",
    ];
    let tasks = (1..).zip(titles).map(|(n, title)| PlannedTask {
        n,
        title: title.into(),
        files: Vec::new(),
    });
    ModuleEvent::from(SuperpowersV7Event::RequestPlanApproval {
        path: "docs/superpowers/plans/2026-12-26-orders.md".into(),
        tasks: tasks.collect(),
        checkpoints: Vec::new(),
    })
}

/// The question the child in `web` asks.
fn form_library() -> PartiturTool {
    let option = |label: &str| QuestionOption {
        label: label.into(),
        description: None,
    };
    PartiturTool::AskUser(Question {
        text: "Which form library?".into(),
        options: vec![option("Formik"), option("React Hook Form")],
    })
}

/// Steps 4 to 9 of the sample, and through [`decisions`] the ones after: an orchestrator on the
/// project and its two children on the checked-out branches, the one in `web` to be reviewed at
/// the end. One child waits at a gate, the other asks a question and then finishes. The
/// orchestrator's turn ends after each of its calls, so each report reaches it as a prompt.
/// Returns the orchestrator, the child in `api` and the child in `web`.
fn orchestration(run: &mut Run) -> (SessionId, SessionId, SessionId) {
    let project = run.project.clone();
    let orchestrator = run.app.new_session(project, Scope::Project).unwrap();
    attach(run, &orchestrator);
    let title = "Checkout redesign";
    run.app.rename_session(orchestrator.clone(), title).unwrap();
    let wish = "Split the checkout redesign across api and web.";
    prompt(run, &orchestrator, wish);
    let endpoint = "Add POST /orders to the api, as the plan's task 2 says.";
    let form = "Build the order form in web, as the plan's task 3 says.";
    let split = vec![
        proposed("api", "Add the endpoint", endpoint),
        ProposedChild {
            suggested: reviewed(ReviewMode::AtEnd),
            ..proposed("web", "Build the form", form)
        },
    ];
    call(run, &orchestrator, OrchestratorTool::ProposeChildren(split));
    end_turn(run, &orchestrator);
    let children = approve(run, &orchestrator);
    assert_eq!(children.len(), 2);
    let (api, web) = (children[0].clone(), children[1].clone());
    end_turn(run, &orchestrator);

    call(run, &api, plan_approval());
    let plan = "The plan is in docs/superpowers/plans/2026-12-26-orders.md. It has four tasks.";
    say(run, &api, plan);
    end_turn(run, &api);
    let approved = Some(GateDecision::Approve);
    send(
        run,
        &orchestrator,
        &api,
        "Approved. Go on with task 1.",
        approved,
    );
    end_turn(run, &orchestrator);

    call(run, &web, form_library());
    end_turn(run, &web);
    send(run, &orchestrator, &web, "React Hook Form.", None);
    end_turn(run, &orchestrator);
    say(run, &web, "The form is built and tested.");
    end_turn(run, &web);
    end_turn(run, &orchestrator);

    decisions(run, &orchestrator, &api, &web);
    (orchestrator, api, web)
}

/// Steps 10 to 13 of the sample: the child in `api` proposes a title, the user rejects a third
/// child and approves reviews at the end for the child in `api` and none for the one in `web`,
/// and the orchestrator prompts the child in `web`, which is told with that prompt that its
/// reviews are off.
fn decisions(run: &mut Run, orchestrator: &SessionId, api: &SessionId, web: &SessionId) {
    let title = "Add the orders endpoint".into();
    call(run, api, SessionTool::ProposeTitle { title });

    let third = proposed("web", "Style the form", "Style the order form in web.");
    let split = OrchestratorTool::ProposeChildren(vec![third]);
    call(run, orchestrator, split);
    end_turn(run, orchestrator);
    let (rejected, _) = undecided(run, orchestrator);
    let note = Some("Not yet.".to_owned());
    let parent = orchestrator.clone();
    run.app.reject_proposal(parent, rejected, note).unwrap();
    settle(run);

    let review = |child: &SessionId, mode| ProposedSettings {
        child: child.clone(),
        suggested: reviewed(mode),
    };
    let settings = vec![
        review(api, ReviewMode::AtEnd),
        review(web, ReviewMode::None),
    ];
    let settings = OrchestratorTool::ConfigureChildren(settings);
    call(run, orchestrator, settings);
    end_turn(run, orchestrator);
    let (configured, _) = undecided(run, orchestrator);
    let card = run.app.settings_start(orchestrator, &configured).unwrap();
    let rows = card.into_iter().map(|row| (row.child, row.settings));
    let parent = orchestrator.clone();
    let approval = run.app.approve_settings(parent, configured, rows.collect());
    assert_eq!(approval.unwrap().len(), 2);
    settle(run);

    send(run, orchestrator, web, "Add validation to the form.", None);
}

/// The text of every prompt `session` was sent, oldest first.
fn prompts(run: &Run, session: &SessionId) -> Vec<String> {
    let mut texts = Vec::new();
    for call in run.backend.calls() {
        if let Call::Prompt {
            session: prompted,
            content,
        } = call
            && &prompted == session
            && let [PromptContent::Text(text)] = content.as_slice()
        {
            texts.push(text.clone());
        }
    }
    texts
}

/// How a rendered file starts: its `title`, and how the file called `name` is renewed.
fn head(title: &str, name: &str) -> String {
    format!(
        "# {title}\n\nRendered by `cargo test -p partitur-core --test prompts`. Never edit this file: change the text under `prompts/`, run the test and copy `target/prompts/{name}` over it.\n"
    )
}

/// A section of a rendered file: its `heading`, and `text` as it is sent, in a fence of four
/// backticks.
fn section(heading: &str, text: &str) -> String {
    assert!(!text.contains("````"), "{heading} would close its fence");
    format!("\n## {heading}\n\n````text\n{text}\n````\n")
}

/// What a session in `role` reads before its first prompt, `session` being the sample's: the
/// system text its backend session was opened with, the tool guide, and the names of the tools
/// it is listed, with HTML on.
fn opening(run: &Run, role: ToolRole, session: &SessionId) -> String {
    let setups = run.backend.setups();
    let (_, setup) = setups.iter().find(|(opened, _)| opened == session).unwrap();
    let tools: Vec<String> = listing(role, true, None)
        .iter()
        .map(|tool| {
            let mark = if tool.loads_at_start {
                " (loads at the start)"
            } else {
                ""
            };
            format!("- `{}`{mark}\n", tool.name)
        })
        .collect();
    [
        section("System text", &setup.instructions),
        section("Tool guide", &tool_guide(role)),
        format!("\n## Tools\n\n{}", tools.concat()),
    ]
    .concat()
}

/// The sections of the prompts a session was sent, each under its heading.
fn sections(prompts: &[(&str, &String)]) -> String {
    let sections: Vec<String> = prompts
        .iter()
        .map(|(heading, text)| section(heading, text))
        .collect();
    sections.concat()
}

/// `plain.md`: what the plain session read, the first prompt of the session it proposed, and
/// what it was told once the user approved that session.
fn plain_md(run: &Run, sessions: &Sessions) -> String {
    let own = prompts(run, &sessions.plain);
    let proposed = prompts(run, &sessions.proposed);
    assert_eq!((own.len(), proposed.len()), (2, 1));
    [
        head("What a plain session receives", "plain.md"),
        opening(run, ToolRole::Plain, &sessions.plain),
        sections(&[
            ("First prompt", &own[0]),
            (
                "First prompt of a session another session proposed",
                &proposed[0],
            ),
            ("After the user approved the proposed session", &own[1]),
        ]),
    ]
    .concat()
}

/// `orchestrator.md`: what the orchestrator read, every prompt it was sent, in order, and what it
/// reads when Partitur rejects a call.
fn orchestrator_md(run: &Run, sessions: &Sessions) -> String {
    let headings = [
        "First prompt",
        "After the user approved the children",
        "A child waits at a gate",
        "A child asks a question",
        "A child's result",
        "A child proposes a title",
        "After the user rejected a proposal",
        "After the user approved new settings",
    ];
    let own = prompts(run, &sessions.orchestrator);
    assert_eq!(own.len(), headings.len());
    let prompts: Vec<(&str, &String)> = headings.into_iter().zip(&own).collect();
    let reason = CheckReason::from("git commit records a commit in api".to_owned());
    let rejections = format!(
        "\n## When Partitur rejects a call\n\n\
         Claude Code reads one of these as the result of the call. Any other agent only learns that \
         the call\nwas rejected. When the command checker judged that a command writes:\n\n\
         ````text\n{}\n````\n\n\
         When a rule rejected an edit, a deletion or a move:\n\n\
         ````text\n{}\n````\n",
        Rejection::by_checker(&reason).as_str(),
        Rejection::by_rule().as_str(),
    );
    [
        head("What an orchestrator receives", "orchestrator.md"),
        opening(run, ToolRole::Orchestrator, &sessions.orchestrator),
        sections(&prompts),
        rejections,
    ]
    .concat()
}

/// `child.md`: what the child in `api` read, its first prompt and the one its orchestrator
/// approved its plan with, and the prompt that told the child in `web` of its new review mode.
fn child_md(run: &Run, sessions: &Sessions) -> String {
    let api = prompts(run, &sessions.api);
    let web = prompts(run, &sessions.web);
    assert_eq!((api.len(), web.len()), (2, 3));
    [
        head("What a child session receives", "child.md"),
        opening(run, ToolRole::Child, &sessions.api),
        sections(&[
            ("First prompt", &api[0]),
            ("A prompt from its orchestrator", &api[1]),
            ("After the review mode changed", &web[2]),
        ]),
    ]
    .concat()
}

/// The distinct texts among `texts`, in order, each with the roles that share it.
fn shared(texts: Vec<(&'static str, String)>) -> Vec<(Vec<&'static str>, String)> {
    let mut groups: Vec<(Vec<&'static str>, String)> = Vec::new();
    for (role, text) in texts {
        if let Some((roles, _)) = groups.iter_mut().find(|(_, known)| *known == text) {
            roles.push(role);
        } else {
            groups.push((vec![role], text));
        }
    }
    groups
}

/// The blocks of one part of a tool, its `part` being the description or the input schema: each
/// distinct text in a fence of `kind`. Where the roles are listed different texts, each block
/// names the roles it is for.
fn tool_part(part: &str, kind: &str, texts: Vec<(&'static str, String)>) -> String {
    let groups = shared(texts);
    let differ = groups.len() > 1;
    let blocks: Vec<String> = groups
        .into_iter()
        .map(|(roles, text)| {
            let readers = if differ {
                format!(", for {}", roles.join(", "))
            } else {
                String::new()
            };
            format!("\n{part}{readers}:\n\n````{kind}\n{text}\n````\n")
        })
        .collect();
    blocks.concat()
}

/// `value` with the keys of every object in alphabetical order, which mean nothing in JSON.
/// `serde_json` writes an object's keys as they were inserted once any crate of a build turns on
/// its `preserve_order`, and in alphabetical order otherwise, so a schema written as it comes
/// would differ between a build of this crate alone and one of the workspace.
fn in_key_order(value: &Value) -> Value {
    match value {
        Value::Object(members) => {
            let mut keys: Vec<&String> = members.keys().collect();
            keys.sort();
            let ordered = keys
                .into_iter()
                .map(|key| (key.clone(), in_key_order(&members[key])));
            Value::Object(ordered.collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(in_key_order).collect()),
        scalar => scalar.clone(),
    }
}

/// The section of the tool `name` in `tools.md`: the roles it is offered to, whether it loads
/// at the start, and its description and input schema as each role is listed them, the schema
/// [in key order](in_key_order).
fn tool_section(name: &str, listings: &[(&'static str, Vec<ListedTool>)]) -> String {
    let mut offered = Vec::new();
    for (role, tools) in listings {
        for tool in tools.iter().filter(|tool| tool.name == name) {
            offered.push((*role, tool));
        }
    }
    let roles: Vec<&str> = offered.iter().map(|(role, _)| *role).collect();
    let at_start = offered[0].1.loads_at_start;
    assert!(
        offered
            .iter()
            .all(|(_, tool)| tool.loads_at_start == at_start)
    );
    let loads = if at_start {
        " It loads at the start."
    } else {
        ""
    };
    let descriptions = offered
        .iter()
        .map(|(role, tool)| (*role, tool.description.clone()));
    let schemas = offered.iter().map(|(role, tool)| {
        let schema = serde_json::to_string_pretty(&in_key_order(&tool.schema)).unwrap();
        (*role, schema)
    });
    [
        format!("\n## {name}\n\nOffered to: {}.{loads}\n", roles.join(", ")),
        tool_part("Description", "text", descriptions.collect()),
        tool_part("Input schema", "json", schemas.collect()),
    ]
    .concat()
}

/// `tools.md`: every tool as the tool server lists it to the sample's sessions, with the note
/// of each on the backends a proposal may ask for. The tools stand in the order an orchestrator
/// is listed them, then the ones only the other roles are offered.
fn tools_md(run: &Run, sessions: &Sessions) -> String {
    let readers = [&sessions.plain, &sessions.orchestrator, &sessions.api];
    let mut listings = Vec::new();
    for ((role, name), session) in ROLES.into_iter().zip(readers) {
        let note = run.notes.note(session);
        listings.push((name, listing(role, true, note.as_deref())));
    }
    let mut names: Vec<&str> = Vec::new();
    for reader in [1, 0, 2] {
        for tool in &listings[reader].1 {
            if !names.contains(&tool.name) {
                names.push(tool.name);
            }
        }
    }
    let tools: Vec<String> = names
        .into_iter()
        .map(|name| tool_section(name, &listings))
        .collect();
    [head("The tools", "tools.md"), tools.concat()].concat()
}

/// `checker.md`: the prompt a command checker judges `git -C api status` with, a command the
/// built-in table does not pass. The facts are the ones the app hands the checker of the
/// sample's orchestrator: its folder, the root; the protected folders, the root and both
/// repositories, since neither child works in a worktree; and the free folders. The
/// prompt comes from the function that builds it, since the app joins these paths, which reads
/// otherwise on Windows. A checker reads nothing else, which is checked here since the file
/// says so.
fn checker_md() -> String {
    let checker = ToolRole::Checker;
    assert_eq!(system_text(checker) + &tool_guide(checker), "");
    assert!(listing(checker, true, None).is_empty());
    let command = "git -C api status";
    assert!(!passes(command, &AllowedCommands::default()));
    let folder = at(ROOT);
    let protected = ["", "/api", "/web"].map(|below| at(format!("{ROOT}{below}")));
    let free = ["docs", ".superpowers", "_bmad-output"].map(|name| at(format!("{ROOT}/{name}")));
    let facts = CheckFacts {
        command,
        folder: &folder,
        protected: &protected,
        free: &free,
    };
    let said = "A command checker gets no system text, no tool guide and no tool. This prompt is all it reads.\n";
    [
        head("What a command checker receives", "checker.md"),
        format!("\n{said}"),
        section("The prompt", &check_prompt(&facts).unwrap()),
    ]
    .concat()
}

/// `text` as the files show it: each session's id replaced by its name in the sample, and each
/// path below the sample's root written with `/`, which a path the app joined is not on
/// Windows.
fn as_sample(text: &str, sessions: &Sessions) -> String {
    let sample = [
        (&sessions.plain, "plain01"),
        (&sessions.proposed, "plain02"),
        (&sessions.orchestrator, "orch01"),
        (&sessions.api, "child01"),
        (&sessions.web, "child02"),
    ];
    let mut named = text.to_owned();
    for (session, name) in sample {
        named = named.replace(&session.to_string(), name);
    }
    let mut parts = named.split(ROOT);
    let mut shown = parts.next().unwrap().to_owned();
    for part in parts {
        let end = part.find(|c: char| c.is_whitespace() || c == '"');
        let (path, rest) = part.split_at(end.unwrap_or(part.len()));
        shown.push_str(ROOT);
        shown.push_str(&path.replace('\\', "/"));
        shown.push_str(rest);
    }
    shown
}

/// Writes each of `rendered` under `target/prompts/`, then checks that each equals its copy
/// under `docs/prompts/`.
fn compare(rendered: &[(&str, String)], sessions: &Sessions) {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let (target, docs) = (
        workspace.join("target/prompts"),
        workspace.join("docs/prompts"),
    );
    fs::create_dir_all(&target).unwrap();
    let rendered: Vec<(&str, String)> = rendered
        .iter()
        .map(|(name, text)| (*name, as_sample(text, sessions)))
        .collect();
    for (name, text) in &rendered {
        fs::write(target.join(name), text).unwrap();
    }
    for (name, text) in &rendered {
        assert_eq!(
            fs::read_to_string(docs.join(name)).unwrap_or_default(),
            *text,
            "docs/prompts/{name} is stale: copy target/prompts/{name} over it"
        );
    }
}

#[test]
fn the_rendered_prompts_are_current() {
    let mut run = sample();
    let (plain, proposed) = plain_sessions(&mut run);
    let (orchestrator, api, web) = orchestration(&mut run);
    let sessions = Sessions {
        plain,
        proposed,
        orchestrator,
        api,
        web,
    };
    let rendered = [
        ("plain.md", plain_md(&run, &sessions)),
        ("orchestrator.md", orchestrator_md(&run, &sessions)),
        ("child.md", child_md(&run, &sessions)),
        ("tools.md", tools_md(&run, &sessions)),
        ("checker.md", checker_md()),
    ];
    compare(&rendered, &sessions);
}
