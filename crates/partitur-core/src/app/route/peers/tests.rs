#![allow(clippy::disallowed_methods)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::testing::at;
use std::sync::Arc;

use tempfile::TempDir;

use super::*;
use crate::Role;
use crate::app::Approval;
use crate::app::test_support::select;
use crate::app::test_support::{
    Fixture, answer_files, ask_merge_or_pr, backend_id, choice, event, fixture, fixture_on,
    fixture_with, from_card, project_dir, prompts, proposal_settings, send, work_and_private,
};
use crate::archive::Archived;
use crate::backend::{AgentUpdate, ApprovedChild, BackendEvent, ProposedChild, StopReason};
use crate::ids::{BackendSessionId, ConfigValueId, ProjectId, ProposalId, RepositoryId};
use crate::orchestrator::PROPOSAL_RECORDED;
use crate::peers::{session_started_prompt, sibling_note};
use crate::record::TranscriptRecord;
use crate::session::{BranchMode, Scope, Status, TitleSource};
use crate::store::{Store, StoreEvent};
use crate::testing::{Call, MemoryStore, RecordingReply, apply_store};
use crate::tool_call::ToolCall;
use crate::transcript::Entry;
use crate::workflow::ModuleEvent;
use crate::workflow::{self, superpowers_v7};

fn attached(fixture: &mut Fixture, project: &ProjectId, scope: Scope, created: u64) -> SessionId {
    let session = fixture.app.new_session(project.clone(), scope).unwrap();
    let calls = fixture.backend.calls();
    let (request, _, _) = calls.last().unwrap().as_new_session().unwrap();
    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: session.clone(),
            backend_session: BackendSessionId::new(format!("b-{session}")),
            config: Vec::new(),
        })
        .unwrap();
    fixture
        .app
        .change_session(session.clone(), |changed| {
            changed.created_at = created;
            changed.title = format!("s{created}");
        })
        .unwrap();
    session
}

fn api() -> Scope {
    Scope::Repository(RepositoryId::try_from("api").unwrap())
}

fn call(fixture: &mut Fixture, caller: &SessionId, tool: PeerTool) -> Result<String, String> {
    let reply = RecordingReply::new();
    fixture
        .app
        .call_tool(ToolCall {
            session: caller.clone(),
            tool: tool.into(),
            reply: reply.clone(),
        })
        .unwrap();
    let mut answers = reply.answers();
    assert_eq!(answers.len(), 1);
    answers.pop().unwrap()
}

#[test]
fn list_sessions_lists_live_newest_first_then_archived() {
    let dir = project_dir(&["api", "web"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let old = attached(&mut fixture, &project, api(), 1);
    let middle = attached(&mut fixture, &project, api(), 2);
    let new = attached(&mut fixture, &project, api(), 3);
    let archived = attached(&mut fixture, &project, api(), 4);
    fixture
        .app
        .change_session(archived.clone(), |changed| {
            changed.archived = Some(Archived { at: 9 });
        })
        .unwrap();

    let answer = call(&mut fixture, &old, PeerTool::ListSessions).unwrap();

    let ids: Vec<String> = answer
        .lines()
        .skip(1)
        .map(|line| line.split(" · ").nth(2).unwrap().to_owned())
        .collect();
    assert_eq!(answer.lines().next(), Some("sessions:"));
    assert_eq!(
        ids,
        [new, middle, old, archived]
            .map(|id| format!("session {id}"))
            .to_vec()
    );
    assert!(answer.lines().nth(3).unwrap().ends_with(" · this session"));
    assert!(answer.lines().last().unwrap().ends_with(" · archived"));
}

#[test]
fn list_sessions_is_offered_to_every_role() {
    let dir = project_dir(&["api", "web"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let orchestrator = attached(&mut fixture, &project, Scope::Project, 1);
    assert!(
        fixture
            .app
            .session(&orchestrator)
            .unwrap()
            .role
            .is_orchestrator()
    );
    let child = attached(&mut fixture, &project, api(), 2);
    fixture
        .app
        .change_session(child.clone(), |changed| {
            changed.role = Role::Child {
                parent: orchestrator.clone(),
            };
        })
        .unwrap();
    let plain = attached(&mut fixture, &project, api(), 3);

    for caller in [&plain, &orchestrator, &child] {
        assert!(call(&mut fixture, caller, PeerTool::ListSessions).is_ok());
    }
}

#[test]
fn list_sessions_covers_only_the_callers_project() {
    let one = project_dir(&["api"]);
    let other = project_dir(&["api"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(one.path()));
    let elsewhere = fixture.open(&at(other.path()));
    let mine = attached(&mut fixture, &project, api(), 1);
    let foreign = attached(&mut fixture, &elsewhere, api(), 2);

    let answer = call(&mut fixture, &mine, PeerTool::ListSessions).unwrap();

    assert!(answer.contains(&mine.to_string()));
    assert!(!answer.contains(&foreign.to_string()));
}

#[test]
fn propose_session_is_refused_for_an_orchestrator_and_a_child() {
    let dir = project_dir(&["api", "web"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let orchestrator = attached(&mut fixture, &project, Scope::Project, 1);
    let child = attached(&mut fixture, &project, api(), 2);
    fixture
        .app
        .change_session(child.clone(), |changed| {
            changed.role = Role::Child {
                parent: orchestrator.clone(),
            };
        })
        .unwrap();
    let propose = || PeerTool::ProposeSession {
        suggested: crate::Suggested::default(),
        repository: None,
        title: "t".into(),
        prompt: "p".into(),
        base: None,
    };

    assert_eq!(
        call(&mut fixture, &orchestrator, propose()),
        Err("an orchestrator proposes children with propose_children".to_owned())
    );
    assert_eq!(
        call(&mut fixture, &child, propose()),
        Err("a child cannot start sessions; ask your orchestrator".to_owned())
    );
}

#[test]
fn list_sessions_shows_the_step_and_the_gate_a_session_waits_at() {
    let dir = project_dir(&["api"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let asker = attached(&mut fixture, &project, api(), 1);
    let waiting = attached(&mut fixture, &project, api(), 2);
    let reply = RecordingReply::new();
    fixture
        .app
        .call_tool(ToolCall {
            session: waiting.clone(),
            tool: ModuleEvent::from(superpowers_v7::Event::RequestDesignApproval {
                path: "design.md".into(),
            })
            .into(),
            reply: reply.clone(),
        })
        .unwrap();
    let status = fixture
        .app
        .session(&waiting)
        .unwrap()
        .workflow
        .clone()
        .unwrap();
    let step = workflow::step_cell(&status).label;
    let (module, kind) = fixture.app.gate_open(&waiting).unwrap();
    let word = workflow::gate_texts(module, &kind).word;

    let answer = call(&mut fixture, &asker, PeerTool::ListSessions).unwrap();

    let line = answer
        .lines()
        .find(|line| line.contains(&waiting.to_string()))
        .unwrap();
    assert!(
        line.ends_with(&format!(" · {step} · waits at its {word}")),
        "{line}"
    );
}

fn propose_session(repository: Option<&str>, title: &str, prompt: &str) -> PeerTool {
    PeerTool::ProposeSession {
        repository: repository.map(|name| RepositoryId::try_from(name).unwrap()),
        title: title.into(),
        prompt: prompt.into(),
        base: None,
        suggested: crate::Suggested::default(),
    }
}

/// The id and children of the session's only undecided proposal.
fn proposal(app: &App, session: &SessionId) -> (ProposalId, Vec<ProposedChild>) {
    let found: Vec<_> = app
        .undecided
        .proposals_of(session)
        .into_iter()
        .map(|id| {
            let children = app.undecided.children(session, &id).to_vec();
            (id, children)
        })
        .collect();
    assert_eq!(found.len(), 1);
    found[0].clone()
}

/// A plain session in `api` that ran a turn in which it proposed a sibling in `api`, with
/// the fixture, the project folder and the proposal's id.
struct Proposer {
    dir: TempDir,
    fixture: Fixture,
    session: SessionId,
    proposal: ProposalId,
}

fn proposer() -> Proposer {
    let dir = project_dir(&["api"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = attached(&mut fixture, &project, api(), 1);
    fixture
        .app
        .change_session(session.clone(), |changed| {
            changed.model = Some(ConfigValueId::new("opus"));
            changed.effort = Some(ConfigValueId::new("high"));
        })
        .unwrap();
    select(&mut fixture.app, &fixture.store, session.clone());
    fixture.app.submit_prompt("Hand it off").unwrap();
    answer_files(&mut fixture);
    let answer = call(
        &mut fixture,
        &session,
        propose_session(Some("api"), "Follow-up", "Do the rest"),
    );
    assert_eq!(answer, Ok(PROPOSAL_RECORDED.to_owned()));
    send(
        &mut fixture,
        &session,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    let (proposal, _) = proposal(&fixture.app, &session);
    Proposer {
        dir,
        fixture,
        session,
        proposal,
    }
}

/// Approves the proposer's sibling as proposed and returns the session it started.
fn approve(proposer: &mut Proposer) -> SessionId {
    let card = from_card(
        &proposer.fixture.app,
        &proposer.session,
        vec![choice("api", "Do the rest", "Follow-up", false)],
    );
    let approval = proposer
        .fixture
        .app
        .approve_proposal(proposer.session.clone(), proposer.proposal.clone(), card)
        .unwrap();
    answer_files(&mut proposer.fixture);
    let Approval::Started(started) = approval else {
        panic!("the approval waits for git");
    };
    assert_eq!(started.len(), 1);
    started[0].clone()
}

#[test]
fn a_plain_session_proposes_a_sibling() {
    let Proposer {
        fixture, session, ..
    } = proposer();

    let (id, children) = proposal(&fixture.app, &session);
    let expected = vec![ProposedChild {
        suggested: crate::Suggested::default(),
        repository: RepositoryId::try_from("api").unwrap(),
        prompt: "Do the rest".into(),
        title: "Follow-up".into(),
        title_source: TitleSource::Given,
        base: None,
    }];
    assert_eq!(children, expected);
    let recorded = Entry::Proposal {
        id,
        children: expected,
        decision: None,
    };
    assert!(fixture.app.loaded(&session).entries().contains(&recorded));
    // An undecided sibling holds the proposer as a split holds an orchestrator: it asks you.
    assert_eq!(
        fixture.app.session(&session).unwrap().status,
        Status::WaitingForYou
    );
}

#[test]
fn propose_session_records_the_suggestions() {
    let dir = project_dir(&["api"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let caller = attached(&mut fixture, &project, api(), 1);

    let answer = call(
        &mut fixture,
        &caller,
        PeerTool::ProposeSession {
            repository: None,
            title: "T".into(),
            prompt: "Do it".into(),
            base: None,
            suggested: crate::Suggested {
                model: Some("opus".into()),
                ..crate::Suggested::default()
            },
        },
    );

    assert_eq!(answer, Ok(PROPOSAL_RECORDED.to_owned()));
    let (_, children) = proposal(&fixture.app, &caller);
    assert_eq!(children[0].suggested.model.as_deref(), Some("opus"));
}

/// A plain session in `api` on `claude-work`, of a project whose settings set `backends` and
/// `models` where given, with the project folder and the fixture.
fn restricted(backends: Option<&[&str]>, models: Option<&[&str]>) -> (TempDir, Fixture, SessionId) {
    let store = MemoryStore::new();
    store.set_default_settings(proposal_settings(backends, models));
    let dir = project_dir(&["api"]);
    let mut fixture = fixture_on(store, work_and_private(), backend_id("claude-work"));
    let project = fixture.open(&at(dir.path()));
    let caller = attached(&mut fixture, &project, api(), 1);
    (dir, fixture, caller)
}

/// A `propose_session` call in the caller's repository that suggests `suggested`.
fn suggesting(suggested: crate::Suggested) -> PeerTool {
    PeerTool::ProposeSession {
        repository: None,
        title: "T".into(),
        prompt: "Do it".into(),
        base: None,
        suggested,
    }
}

/// A suggestion of `backend` and `model` where given.
fn settings_of(backend: Option<&str>, model: Option<&str>) -> crate::Suggested {
    crate::Suggested {
        backend: backend.map(Into::into),
        model: model.map(Into::into),
        ..crate::Suggested::default()
    }
}

/// How many undecided proposals `session` has.
fn proposals(app: &App, session: &SessionId) -> usize {
    app.undecided.proposals_of(session).len()
}

#[test]
fn a_backend_the_project_does_not_allow_is_refused() {
    let (_dir, mut fixture, caller) = restricted(Some(&["claude-work"]), None);

    let other = call(
        &mut fixture,
        &caller,
        suggesting(settings_of(Some("copilot-private"), None)),
    );
    let unknown = call(
        &mut fixture,
        &caller,
        suggesting(settings_of(Some("nope"), None)),
    );

    assert_eq!(
        other,
        Err(
            "backend \"copilot-private\" is not allowed in this project; allowed: claude-work"
                .to_owned()
        )
    );
    assert_eq!(
        unknown,
        Err("backend \"nope\" is not allowed in this project; allowed: claude-work".to_owned())
    );
    assert_eq!(proposals(&fixture.app, &caller), 0);
    let allowed = call(
        &mut fixture,
        &caller,
        suggesting(settings_of(Some("CLAUDE-WORK"), None)),
    );
    assert_eq!(allowed, Ok(PROPOSAL_RECORDED.to_owned()));
}

#[test]
fn a_model_the_project_does_not_allow_is_refused() {
    let (_dir, mut fixture, caller) = restricted(None, Some(&["claude-work/opus"]));

    let refused = call(
        &mut fixture,
        &caller,
        suggesting(settings_of(None, Some("haiku"))),
    );

    assert_eq!(
        refused,
        Err(
            "model \"haiku\" is not allowed for claude-work in this project; allowed: opus"
                .to_owned()
        )
    );
    assert_eq!(proposals(&fixture.app, &caller), 0);
    let on_the_named_backend = call(
        &mut fixture,
        &caller,
        suggesting(settings_of(Some("claude-work"), Some("haiku"))),
    );
    assert_eq!(on_the_named_backend, refused);
    let in_another_case = call(
        &mut fixture,
        &caller,
        suggesting(settings_of(None, Some("OPUS"))),
    );
    assert_eq!(in_another_case, Ok(PROPOSAL_RECORDED.to_owned()));
    assert_eq!(proposals(&fixture.app, &caller), 1);
}

#[test]
fn a_model_of_a_backend_without_a_restriction_is_recorded() {
    let (_dir, mut fixture, caller) = restricted(None, Some(&["claude-work/opus"]));

    let answer = call(
        &mut fixture,
        &caller,
        suggesting(settings_of(Some("copilot-private"), Some("haiku"))),
    );

    assert_eq!(answer, Ok(PROPOSAL_RECORDED.to_owned()));
}

#[test]
fn a_model_the_agent_lists_under_an_allowed_name_is_recorded() {
    let (_dir, mut fixture, caller) = restricted(None, Some(&["claude-work/opus"]));
    let models = ["claude-opus-5-5", "haiku"].map(|id| crate::backend::ConfigChoice {
        id: ConfigValueId::new(id),
        name: if id == "haiku" { "Haiku" } else { "Opus" }.into(),
    });
    send(
        &mut fixture,
        &caller,
        AgentUpdate::ConfigOptions(vec![crate::backend::ConfigOption {
            id: crate::ids::ConfigId::new("model"),
            name: "Model".into(),
            category: crate::backend::ConfigCategory::Model,
            current: ConfigValueId::new("haiku"),
            choices: models.to_vec(),
        }]),
    );

    let unknown = call(
        &mut fixture,
        &caller,
        suggesting(settings_of(None, Some("sonnet"))),
    );
    let listed = call(
        &mut fixture,
        &caller,
        suggesting(settings_of(None, Some("claude-opus-5-5"))),
    );

    assert!(unknown.is_err(), "{unknown:?}");
    assert_eq!(listed, Ok(PROPOSAL_RECORDED.to_owned()));
}

#[test]
fn without_settings_any_suggestion_is_recorded() {
    let (_dir, mut fixture, caller) = restricted(None, None);

    let answer = call(
        &mut fixture,
        &caller,
        suggesting(settings_of(Some("nope"), Some("x"))),
    );

    assert_eq!(answer, Ok(PROPOSAL_RECORDED.to_owned()));
}

#[test]
fn with_unusable_rules_any_suggestion_is_recorded() {
    let (_dir, mut fixture, caller) = restricted(Some(&["nope"]), None);

    let answer = call(
        &mut fixture,
        &caller,
        suggesting(settings_of(Some("copilot-private"), Some("x"))),
    );

    assert_eq!(answer, Ok(PROPOSAL_RECORDED.to_owned()));
}

#[test]
fn a_proposed_sibling_keeps_its_base_and_a_cleaned_title() {
    let dir = project_dir(&["api"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let caller = attached(&mut fixture, &project, api(), 1);

    let answer = call(
        &mut fixture,
        &caller,
        PeerTool::ProposeSession {
            suggested: crate::Suggested::default(),
            repository: None,
            title: "Follow\n  up".into(),
            prompt: "Do the rest".into(),
            base: Some("feature".into()),
        },
    );

    assert_eq!(answer, Ok(PROPOSAL_RECORDED.to_owned()));
    let (_, children) = proposal(&fixture.app, &caller);
    assert_eq!(children[0].title, "Follow up");
    assert_eq!(children[0].base.as_deref(), Some("feature"));
}

#[test]
fn a_sibling_without_repository_goes_to_the_callers_repository() {
    let dir = project_dir(&["api", "web"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let web = Scope::Repository(RepositoryId::try_from("web").unwrap());
    let caller = attached(&mut fixture, &project, web, 1);

    let answer = call(&mut fixture, &caller, propose_session(None, "", "Do it"));

    assert_eq!(answer, Ok(PROPOSAL_RECORDED.to_owned()));
    let (_, children) = proposal(&fixture.app, &caller);
    assert_eq!(
        children[0].repository,
        RepositoryId::try_from("web").unwrap()
    );
    assert_eq!(children[0].title, "Do it");
    assert_eq!(children[0].title_source, TitleSource::Derived);
}

#[test]
fn a_sibling_without_repository_in_a_folder_repository_goes_there() {
    let dir = project_dir(&[""]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let caller = attached(&mut fixture, &project, Scope::Project, 1);
    assert!(!fixture.app.session(&caller).unwrap().role.is_orchestrator());
    let root = fixture.app.project(&project).unwrap().repositories[0]
        .id
        .clone();

    let answer = call(&mut fixture, &caller, propose_session(None, "t", "Do it"));

    assert_eq!(answer, Ok(PROPOSAL_RECORDED.to_owned()));
    let (_, children) = proposal(&fixture.app, &caller);
    assert_eq!(children[0].repository, root);
}

#[test]
fn a_sibling_without_repository_in_a_folder_without_one_is_refused() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let caller = attached(&mut fixture, &project, Scope::Project, 1);

    let answer = call(&mut fixture, &caller, propose_session(None, "t", "Do it"));

    assert_eq!(
        answer,
        Err("this project has no repository to start a session in".to_owned())
    );
    assert!(fixture.app.no_proposals());
}

#[test]
fn propose_session_refuses_an_unknown_repository_and_a_blank_prompt() {
    let dir = project_dir(&["api", "web"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let caller = attached(&mut fixture, &project, api(), 1);

    assert_eq!(
        call(&mut fixture, &caller, propose_session(Some("db"), "t", "p")),
        Err("unknown repository \"db\"; the repositories are: api, web".to_owned())
    );
    assert_eq!(
        call(
            &mut fixture,
            &caller,
            propose_session(Some("api"), "t", "  ")
        ),
        Err("propose_session needs a prompt".to_owned())
    );
    assert!(fixture.app.no_proposals());
}

#[test]
fn approving_a_sibling_starts_a_top_level_session_with_the_note() {
    let mut proposer = proposer();
    let id = proposer.session.clone();

    let sibling = approve(&mut proposer);

    let app = &proposer.fixture.app;
    let from = app.session(&id).unwrap().clone();
    let started = app.session(&sibling).unwrap();
    assert_eq!(started.role.parent(), None);
    assert!(!started.role.is_orchestrator());
    assert_eq!(started.project, from.project);
    assert_eq!(started.scope, api());
    assert_eq!(started.title, "Follow-up");
    assert_eq!(started.backend, from.backend);
    assert_eq!(started.model, Some(ConfigValueId::new("opus")));
    assert_eq!(started.effort, Some(ConfigValueId::new("high")));
    assert!(proposer.dir.path().exists());
    let mut fixture = proposer.fixture;
    // The started session's connection opens.
    let request = fixture
        .backend
        .calls()
        .iter()
        .filter_map(Call::as_new_session)
        .find(|(_, session, _)| *session == &sibling)
        .map(|(request, _, _)| request)
        .unwrap();
    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: sibling.clone(),
            backend_session: BackendSessionId::new(format!("b-{sibling}")),
            config: Vec::new(),
        })
        .unwrap();
    answer_files(&mut fixture);
    let note = sibling_note(&from.title, &id);
    assert_eq!(
        note,
        format!(
            "Started by session \"s1\" ({id}). Read it with read_session when you need its context."
        )
    );
    // The agent gets the note tagged; the session keeps it as its transcript records it.
    let sent = prompts(&fixture.backend, &sibling);
    assert_eq!(
        sent,
        [format!(
            "<partitur-note>{note}</partitur-note>\n\nDo the rest"
        )]
    );
    assert!(!sent[0].contains("Your session is titled"));
    assert_eq!(
        fixture.app.session(&sibling).unwrap().first_prompt,
        format!("{note}\n\nDo the rest")
    );
}

#[test]
fn an_approved_sibling_takes_the_skill_its_prompt_starts_with() {
    let mut proposer = proposer();

    let approval = proposer
        .fixture
        .app
        .approve_proposal(
            proposer.session.clone(),
            proposer.proposal.clone(),
            vec![choice("api", "/tdd Do the rest", "Follow-up", false)],
        )
        .unwrap();
    answer_files(&mut proposer.fixture);

    let Approval::Started(started) = approval else {
        panic!("the approval waits for git");
    };
    let sibling = proposer.fixture.app.session(&started[0]).unwrap();
    assert_eq!(sibling.skill.as_deref(), Some("/tdd"));
    assert!(sibling.first_prompt.starts_with("Started by session"));
    assert!(sibling.first_prompt.ends_with("/tdd Do the rest"));
}

#[test]
fn an_approved_sibling_without_a_skill_has_none() {
    let mut proposer = proposer();

    let sibling = approve(&mut proposer);

    assert_eq!(proposer.fixture.app.session(&sibling).unwrap().skill, None);
}

#[test]
fn a_sibling_proposal_with_not_exactly_one_row_is_refused() {
    for rows in [
        Vec::new(),
        vec![
            choice("api", "Do the rest", "Follow-up", false),
            choice("api", "Another", "Second", false),
        ],
    ] {
        let mut proposer = proposer();
        let before = proposer.fixture.backend.calls().len();
        let sessions = proposer.fixture.app.sessions.all().len();

        let error = proposer
            .fixture
            .app
            .approve_proposal(proposer.session.clone(), proposer.proposal.clone(), rows)
            .unwrap_err();

        assert!(
            matches!(&error, AppError::InvalidChildren(problem) if problem == "a proposed session has one row"),
            "{error:?}"
        );
        assert_eq!(proposer.fixture.backend.calls().len(), before);
        assert_eq!(proposer.fixture.app.sessions.all().len(), sessions);
    }
}

#[test]
fn approving_a_sibling_wakes_the_proposer_with_session_started() {
    let mut proposer = proposer();

    let sibling = approve(&mut proposer);

    let app = &proposer.fixture.app;
    let started = ApprovedChild {
        session: sibling.clone(),
        repository: RepositoryId::try_from("api").unwrap(),
        prompt: "Do the rest".into(),
        title: "Follow-up".into(),
        auto_allow: false,
        mode: BranchMode::CheckedOut,
        branch: None,
        cwd: app
            .session(&sibling)
            .unwrap()
            .cwd
            .clone()
            .as_path()
            .to_path_buf(),
    };
    let wake = session_started_prompt(&started);
    assert_eq!(
        wake,
        format!(
            "session started:\n- Follow-up · api · session {sibling} · checked-out · in {}\nIt runs on its own and reports nothing back; read it with read_session(session_id).",
            started.cwd.display()
        )
    );
    assert_eq!(
        prompts(&proposer.fixture.backend, &proposer.session),
        ["Hand it off".to_owned(), event(&wake)]
    );
    assert!(app.no_proposals());
}

#[test]
fn a_started_session_line_names_the_branch_it_made() {
    let started = ApprovedChild {
        session: SessionId::new(),
        repository: RepositoryId::try_from("api").unwrap(),
        prompt: "p".into(),
        title: "t".into(),
        auto_allow: false,
        mode: BranchMode::Worktree,
        branch: Some("feature".into()),
        cwd: "/work/api".into(),
    };

    let wake = session_started_prompt(&started);

    assert_eq!(
        wake.lines().nth(1),
        Some(
            format!(
                "- t · api · session {} · worktree feature · in /work/api",
                started.session
            )
            .as_str()
        )
    );
}

#[test]
fn rejecting_a_sibling_wakes_the_proposer_with_the_note() {
    let mut proposer = proposer();

    proposer
        .fixture
        .app
        .reject_proposal(
            proposer.session.clone(),
            proposer.proposal.clone(),
            Some("not now".into()),
        )
        .unwrap();

    assert_eq!(
        prompts(&proposer.fixture.backend, &proposer.session),
        [
            "Hand it off".to_owned(),
            event("proposal rejected by the user\nnote: not now")
        ]
    );
}

#[test]
fn approving_a_sibling_of_an_archived_session_is_refused() {
    let mut proposer = proposer();
    proposer
        .fixture
        .app
        .change_session(proposer.session.clone(), |changed| {
            changed.archived = Some(Archived { at: 9 });
        })
        .unwrap();

    let approval = proposer.fixture.app.approve_proposal(
        proposer.session.clone(),
        proposer.proposal.clone(),
        vec![choice("api", "Do the rest", "Follow-up", false)],
    );

    assert!(matches!(approval, Err(AppError::Archived(id)) if id == proposer.session));
}

#[test]
fn a_sibling_never_reports_back() {
    let mut proposer = proposer();
    let sibling = approve(&mut proposer);
    let before = prompts(&proposer.fixture.backend, &proposer.session);

    send(
        &mut proposer.fixture,
        &sibling,
        AgentUpdate::AgentText("done".into()),
    );
    send(
        &mut proposer.fixture,
        &sibling,
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );

    assert_eq!(
        prompts(&proposer.fixture.backend, &proposer.session),
        before
    );
    assert!(
        proposer
            .fixture
            .app
            .turns
            .deferred(&proposer.session)
            .next()
            .is_none()
    );
}

/// A project with two sessions of `api`, `s1` and `s2`, where `s2` holds a prompt and an
/// answer, over `store`.
struct Reading {
    fixture: Fixture,
    store: MemoryStore,
    project: ProjectId,
    caller: SessionId,
    target: SessionId,
    _dir: TempDir,
}

fn reading() -> Reading {
    reading_over(MemoryStore::new())
}

fn reading_over(store: MemoryStore) -> Reading {
    let mut fixture = fixture_with(store.clone());
    let dir = project_dir(&["api"]);
    let project = fixture.open(&at(dir.path()));
    let caller = attached(&mut fixture, &project, api(), 1);
    let target = attached(&mut fixture, &project, api(), 2);
    fixture
        .app
        .apply_update(&target, &TranscriptRecord::UserText("fix it".into()))
        .unwrap();
    send(&mut fixture, &target, AgentUpdate::AgentText("done".into()));
    Reading {
        fixture,
        store,
        project,
        caller,
        target,
        _dir: dir,
    }
}

/// Makes the target's transcript one that was never opened in this process.
fn unload(reading: &mut Reading) {
    reading.fixture.app.unload(&reading.target);
}

/// Feeds the app what the store reported and checks it reported no error.
fn settle_store(reading: &mut Reading) {
    assert!(apply_store(&mut reading.fixture.app, &reading.store).is_empty());
}

/// Has the caller read `target`'s `page` and returns the reply, answered or not.
fn read(reading: &mut Reading, target: &SessionId, page: Option<usize>) -> Arc<RecordingReply> {
    let reply = RecordingReply::new();
    reading
        .fixture
        .app
        .call_tool(ToolCall {
            session: reading.caller.clone(),
            tool: PeerTool::ReadSession {
                session: target.clone(),
                page,
            }
            .into(),
            reply: reply.clone(),
        })
        .unwrap();
    reply
}

fn whole_target(reading: &Reading) -> String {
    format!(
        "session {} · s2 · page 1 of 1\n\nuser: fix it\n\nagent: done",
        reading.target
    )
}

#[test]
fn reading_a_loaded_session_answers_at_once() {
    let mut reading = reading();
    let target = reading.target.clone();
    let loads = reading.store.update_loads();

    let reply = read(&mut reading, &target, None);
    let earlier = read(&mut reading, &target, Some(1));
    let beyond = read(&mut reading, &target, Some(2));

    assert_eq!(reply.answers(), [Ok(whole_target(&reading))]);
    assert_eq!(earlier.answers(), [Ok(whole_target(&reading))]);
    assert_eq!(
        beyond.answers(),
        [Err(
            "page 2 is out of range; the session has pages 1 to 1".to_owned()
        )]
    );
    assert!(reading.store.take_events().is_empty());
    assert_eq!(reading.store.update_loads(), loads);
}

#[test]
fn a_session_may_read_itself() {
    let mut reading = reading();
    let caller = reading.caller.clone();

    let reply = read(&mut reading, &caller, None);

    assert_eq!(
        reply.answers(),
        [Ok(format!(
            "session {caller} · s1 · page 1 of 1\n\n(no entries yet)"
        ))]
    );
}

#[test]
fn reading_an_unloaded_session_answers_when_its_load_arrives() {
    let mut reading = reading();
    let target = reading.target.clone();
    unload(&mut reading);
    let loads = reading.store.update_loads();

    let reply = read(&mut reading, &target, None);
    let earlier = read(&mut reading, &target, Some(2));

    assert!(reply.answers().is_empty());
    assert!(earlier.answers().is_empty());
    assert_eq!(reading.store.update_loads(), loads + 2);
    settle_store(&mut reading);
    assert_eq!(reply.answers(), [Ok(whole_target(&reading))]);
    assert_eq!(
        earlier.answers(),
        [Err(
            "page 2 is out of range; the session has pages 1 to 1".to_owned()
        )]
    );
    assert!(reading.fixture.app.transcript(&target).is_none());
    assert!(!reading.fixture.app.loading(&target));
}

#[test]
fn a_read_sees_what_was_queued_for_the_session_before_it() {
    let mut reading = reading_over(MemoryStore::held());
    let target = reading.target.clone();
    unload(&mut reading);
    send(
        &mut reading.fixture,
        &target,
        AgentUpdate::AgentText("and more".into()),
    );

    let reply = read(&mut reading, &target, None);
    reading.store.release();
    settle_store(&mut reading);

    assert_eq!(
        reply.answers(),
        [Ok(format!(
            "session {target} · s2 · page 1 of 1\n\nuser: fix it\n\nagent: doneand more"
        ))]
    );
}

/// The answers of the loads the store reported, in the order it queued them.
fn loads(reading: &Reading) -> Vec<StoreEvent> {
    reading.store.release();
    let events = reading.store.take_events();
    assert!(
        events
            .iter()
            .all(|event| matches!(event, StoreEvent::Loaded { .. }))
    );
    events
}

#[test]
fn a_read_leaves_the_transcript_load_of_the_session_under_way_alone() {
    let mut reading = reading_over(MemoryStore::held());
    let target = reading.target.clone();
    unload(&mut reading);
    reading.fixture.app.select_session(target.clone()).unwrap();
    // Kept aside for the transcript, whose load does not hold it; the read's does.
    send(
        &mut reading.fixture,
        &target,
        AgentUpdate::AgentText(" and more".into()),
    );
    let reply = read(&mut reading, &target, None);
    let events = loads(&reading);
    assert_eq!(events.len(), 2);

    // The transcript's load arrives first and does not answer the read.
    reading
        .fixture
        .app
        .apply_store_event(events[0].clone())
        .unwrap();
    assert!(reply.answers().is_empty());
    assert!(reading.fixture.app.transcript(&target).is_some());
    // The read's arrives behind it and neither loads the transcript again nor changes it.
    reading
        .fixture
        .app
        .apply_store_event(events[1].clone())
        .unwrap();

    assert_eq!(
        reply.answers(),
        [Ok(format!(
            "session {target} · s2 · page 1 of 1\n\nuser: fix it\n\nagent: done and more"
        ))]
    );
    assert!(!reading.fixture.app.loading(&target));
    let entries = reading.fixture.app.loaded(&target).entries().to_vec();
    assert_eq!(
        entries,
        [Entry::user("fix it"), Entry::Agent("done and more".into())]
    );
}

#[test]
fn a_transcript_load_leaves_the_read_of_the_session_under_way_alone() {
    let mut reading = reading_over(MemoryStore::held());
    let target = reading.target.clone();
    unload(&mut reading);
    let reply = read(&mut reading, &target, None);
    reading.fixture.app.select_session(target.clone()).unwrap();
    let events = loads(&reading);
    assert_eq!(events.len(), 2);

    // The read's load arrives first: it answers the read and does not load the transcript.
    reading
        .fixture
        .app
        .apply_store_event(events[0].clone())
        .unwrap();
    assert_eq!(reply.answers(), [Ok(whole_target(&reading))]);
    assert!(reading.fixture.app.transcript(&target).is_none());
    assert!(reading.fixture.app.loading(&target));
    assert!(reading.fixture.app.session_view().unwrap().loading);
    // The transcript's arrives behind it, and the read is not answered a second time.
    reading
        .fixture
        .app
        .apply_store_event(events[1].clone())
        .unwrap();

    assert_eq!(reply.answers().len(), 1);
    assert!(!reading.fixture.app.loading(&target));
    assert_eq!(
        reading.fixture.app.loaded(&target).entries(),
        [Entry::user("fix it"), Entry::Agent("done".into())]
    );
}

#[test]
fn a_read_of_another_project_is_refused() {
    let mut reading = reading();
    let other_dir = project_dir(&["api"]);
    let other_project = reading.fixture.open(&at(other_dir.path()));
    let other = attached(&mut reading.fixture, &other_project, api(), 3);
    let unknown = SessionId::new();
    assert_ne!(other_project, reading.project);

    let other_reply = read(&mut reading, &other, None);
    let unknown_reply = read(&mut reading, &unknown, None);

    assert_eq!(
        other_reply.answers(),
        [Err(format!("{other} is not a session of this project"))]
    );
    assert_eq!(
        unknown_reply.answers(),
        [Err(format!("{unknown} is not a session of this project"))]
    );
    assert!(reading.store.take_events().is_empty());
}

#[test]
fn a_read_of_a_session_deleted_meanwhile_is_refused() {
    let mut reading = reading_over(MemoryStore::held());
    let target = reading.target.clone();
    unload(&mut reading);
    let gone = read(&mut reading, &target, None);
    let caller = reading.caller.clone();
    let kept = read(&mut reading, &caller, None);

    reading.fixture.app.delete(target.clone(), &[]).unwrap();
    reading.store.release();
    settle_store(&mut reading);

    assert_eq!(
        gone.answers(),
        [Err(format!("{target} is not a session of this project"))]
    );
    assert_eq!(kept.answers().len(), 1);
    assert!(kept.answers()[0].is_ok());
}

#[test]
fn a_failed_read_answers_the_error() {
    let mut reading = reading();
    let target = reading.target.clone();
    unload(&mut reading);
    reading.store.set_corrupt_updates_of(target.clone());
    let expected = reading
        .store
        .load_records(reading.store.project_of(&target).unwrap(), target.clone())
        .unwrap_err()
        .to_string();

    let reply = read(&mut reading, &target, None);
    settle_store(&mut reading);

    assert_eq!(reply.answers(), [Err(expected)]);
}

#[test]
fn a_proposed_session_can_reuse_a_worktree() {
    let mut proposer = proposer();
    let app = &proposer.fixture.app;
    let api = app.session(&proposer.session).unwrap().cwd.clone();
    let tree = api.parent().unwrap().join("outside").join("feat-x");
    let mut info = crate::testing::repo_info(&api, "main", &["main", "feat/x"], &[]);
    info.worktrees.push(crate::git::WorktreeInfo {
        path: tree.clone(),
        head: crate::git::Head::Branch("feat/x".into()),
        prunable: false,
    });
    proposer.fixture.git.add_repository(api.clone(), info);
    let mut row = choice("api", "Do the rest", "Follow-up", false);
    row.branch.mode = BranchMode::ExistingWorktree;
    row.branch.existing = Some("feat/x".into());
    let rows = vec![row];
    let (session, proposal) = (proposer.session.clone(), proposer.proposal.clone());
    proposer
        .fixture
        .app
        .check_split(&session, &proposal, &rows)
        .unwrap();
    assert!(crate::testing::settle(&mut proposer.fixture.app, &proposer.fixture.git).is_empty());
    let checks = proposer
        .fixture
        .app
        .recheck_split(&session, &proposal, &rows)
        .unwrap();
    assert_eq!(checks[0].problem, None);
    assert_eq!(
        checks[0].note.as_deref(),
        Some("uses its existing worktree")
    );
    let calls = proposer.fixture.git.calls().len();

    let approval = proposer
        .fixture
        .app
        .approve_proposal(session, proposal, rows)
        .unwrap();
    answer_files(&mut proposer.fixture);

    let Approval::Started(started) = approval else {
        panic!("the approval waits for git");
    };
    assert_eq!(proposer.fixture.git.calls().len(), calls);
    let sibling = proposer.fixture.app.session(&started[0]).unwrap();
    assert_eq!(sibling.cwd, tree);
    assert_eq!(
        sibling.workspace,
        crate::session::Workspace::ExistingWorktree {
            branch: "feat/x".into(),
            path: tree
        }
    );
}

// Pins for the move of the peer tools: the order of their checks, each fallback and each text.

#[test]
fn list_sessions_lists_archived_sessions_newest_first_and_ties_in_the_apps_order() {
    let dir = project_dir(&["api"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let first_tie = attached(&mut fixture, &project, api(), 5);
    let second_tie = attached(&mut fixture, &project, api(), 5);
    let old_archived = attached(&mut fixture, &project, api(), 1);
    let new_archived = attached(&mut fixture, &project, api(), 3);
    for session in [&old_archived, &new_archived] {
        fixture
            .app
            .change_session(session.clone(), |changed| {
                changed.archived = Some(Archived { at: 9 });
            })
            .unwrap();
    }

    let answer = call(&mut fixture, &first_tie, PeerTool::ListSessions).unwrap();

    let ids: Vec<String> = answer
        .lines()
        .skip(1)
        .map(|line| line.split(" · ").nth(2).unwrap().to_owned())
        .collect();
    assert_eq!(
        ids,
        [first_tie, second_tie, new_archived, old_archived]
            .map(|id| format!("session {id}"))
            .to_vec()
    );
}

#[test]
fn list_sessions_names_a_question_before_the_gate_it_waits_at() {
    let dir = project_dir(&["api"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let asker = attached(&mut fixture, &project, api(), 1);
    let waiting = attached(&mut fixture, &project, api(), 2);
    let reply = RecordingReply::new();
    fixture
        .app
        .call_tool(ToolCall {
            session: waiting.clone(),
            tool: ModuleEvent::from(superpowers_v7::Event::RequestDesignApproval {
                path: "design.md".into(),
            })
            .into(),
            reply: reply.clone(),
        })
        .unwrap();
    let gate_only = call(&mut fixture, &asker, PeerTool::ListSessions).unwrap();
    ask_merge_or_pr(&mut fixture, &waiting);

    let both = call(&mut fixture, &asker, PeerTool::ListSessions).unwrap();

    let line_of = |answer: &str| {
        answer
            .lines()
            .find(|line| line.contains(&waiting.to_string()))
            .unwrap()
            .to_owned()
    };
    assert!(
        line_of(&gate_only).contains(" · waits at its "),
        "{gate_only}"
    );
    assert!(line_of(&both).contains(" · asks a question"), "{both}");
    assert!(!line_of(&both).contains("waits at its"), "{both}");
}

/// A session of `api` that holds three pages, `a`s, `b`s and `c`s, over `store`.
fn three_pages() -> Reading {
    let mut reading = reading();
    let target = reading.target.clone();
    for letter in ["a", "b", "c"] {
        reading
            .fixture
            .app
            .apply_update(&target, &TranscriptRecord::UserText(letter.repeat(15_000)))
            .unwrap();
    }
    reading
}

#[test]
fn a_read_without_a_page_answers_the_last_one_from_memory_and_from_a_load() {
    let mut reading = three_pages();
    let target = reading.target.clone();

    let loaded_last = read(&mut reading, &target, None);
    let loaded_first = read(&mut reading, &target, Some(1));
    unload(&mut reading);
    let unloaded_last = read(&mut reading, &target, None);
    let unloaded_second = read(&mut reading, &target, Some(2));
    settle_store(&mut reading);

    let head = |page: usize| format!("session {target} · s2 · page {page} of 3\n\n");
    let answer = |reply: &Arc<RecordingReply>| reply.answers().pop().unwrap().unwrap();
    for last in [&loaded_last, &unloaded_last] {
        let text = answer(last);
        assert!(text.starts_with(&head(3)), "{}", &text[..120]);
        assert!(text.contains(&"c".repeat(15_000)));
        assert!(text.ends_with("earlier: read_session(session_id, page: 2)"));
    }
    let first = answer(&loaded_first);
    assert!(first.starts_with(&head(1)));
    assert!(first.contains("user: fix it"));
    assert!(!first.contains("earlier:"));
    let second = answer(&unloaded_second);
    assert!(second.starts_with(&head(2)));
    assert!(second.contains(&"b".repeat(15_000)));
    assert!(second.ends_with("earlier: read_session(session_id, page: 1)"));
}

#[test]
fn an_unloaded_read_queues_one_load_and_answers_nothing_until_it_arrives() {
    let mut reading = reading();
    let target = reading.target.clone();
    unload(&mut reading);
    let loads = reading.store.update_loads();

    let reply = read(&mut reading, &target, None);

    assert!(reply.answers().is_empty());
    assert_eq!(reading.store.update_loads(), loads + 1);
    assert!(!reading.fixture.app.loading(&target));
    settle_store(&mut reading);
    assert_eq!(reply.answers(), [Ok(whole_target(&reading))]);
    assert_eq!(reading.store.update_loads(), loads + 1);
}

#[test]
fn a_read_names_the_title_the_session_had_when_the_call_came() {
    let mut reading = reading();
    let target = reading.target.clone();
    unload(&mut reading);
    let reply = read(&mut reading, &target, None);

    reading
        .fixture
        .app
        .change_session(target.clone(), |renamed| renamed.title = "renamed".into())
        .unwrap();
    settle_store(&mut reading);

    assert_eq!(reply.answers(), [Ok(whole_target(&reading))]);
}

#[test]
fn a_read_of_a_deleted_session_is_refused_at_once() {
    let mut reading = reading();
    let target = reading.target.clone();
    reading.fixture.app.delete(target.clone(), &[]).unwrap();
    let loads = reading.store.update_loads();

    let reply = read(&mut reading, &target, None);

    assert_eq!(
        reply.answers(),
        [Err(format!("{target} is not a session of this project"))]
    );
    assert_eq!(reading.store.update_loads(), loads);
}

#[test]
fn a_failed_read_of_a_session_deleted_meanwhile_is_refused_not_failed() {
    let mut reading = reading();
    let target = reading.target.clone();
    unload(&mut reading);
    reading.store.set_corrupt_updates_of(target.clone());
    let reply = read(&mut reading, &target, None);

    reading.fixture.app.delete(target.clone(), &[]).unwrap();
    settle_store(&mut reading);

    assert_eq!(
        reply.answers(),
        [Err(format!("{target} is not a session of this project"))]
    );
}

#[test]
fn propose_session_prefers_the_repository_it_is_given_to_the_callers() {
    let dir = project_dir(&["api", "web"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let web = Scope::Repository(RepositoryId::try_from("web").unwrap());
    let caller = attached(&mut fixture, &project, web, 1);

    let answer = call(
        &mut fixture,
        &caller,
        propose_session(Some("api"), "t", "Do it"),
    );

    assert_eq!(answer, Ok(PROPOSAL_RECORDED.to_owned()));
    let (_, children) = proposal(&fixture.app, &caller);
    assert_eq!(
        children[0].repository,
        RepositoryId::try_from("api").unwrap()
    );
}

#[test]
fn propose_session_refuses_a_blank_prompt_before_it_looks_at_anything_else() {
    let dir = project_dir(&["api", "web"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let caller = attached(&mut fixture, &project, api(), 1);
    let bare = project_dir(&[]);
    let bare_project = fixture.open(&at(bare.path()));
    let without_repository = attached(&mut fixture, &bare_project, Scope::Project, 2);

    let unknown_repository = call(
        &mut fixture,
        &caller,
        propose_session(Some("db"), "t", " \n"),
    );
    let no_repository = call(
        &mut fixture,
        &without_repository,
        propose_session(None, "t", ""),
    );

    assert_eq!(
        unknown_repository,
        Err("propose_session needs a prompt".to_owned())
    );
    assert_eq!(
        no_repository,
        Err("propose_session needs a prompt".to_owned())
    );
    assert!(fixture.app.no_proposals());
}

#[test]
fn propose_session_refuses_a_blank_prompt_even_when_the_callers_project_is_gone() {
    let dir = project_dir(&["api"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let caller = attached(&mut fixture, &project, api(), 1);
    fixture.app.sessions.replace_projects(Vec::new());
    let reply = RecordingReply::new();

    let blank = fixture.app.call_tool(ToolCall {
        session: caller.clone(),
        tool: propose_session(None, "t", " ").into(),
        reply: reply.clone(),
    });
    let reply_to_filled = RecordingReply::new();
    let filled = fixture.app.call_tool(ToolCall {
        session: caller.clone(),
        tool: propose_session(None, "t", "Do it").into(),
        reply: reply_to_filled.clone(),
    });

    assert!(blank.is_ok());
    assert_eq!(
        reply.answers(),
        [Err("propose_session needs a prompt".to_owned())]
    );
    let error = filled.unwrap_err();
    assert!(matches!(&error, AppError::UnknownProject(_)), "{error:?}");
    assert_eq!(reply_to_filled.answers(), [Err(error.to_string())]);
}

#[test]
fn propose_session_checks_the_repository_before_the_projects_rules() {
    let (_dir, mut fixture, caller) = restricted(Some(&["claude-work"]), None);

    let answer = call(
        &mut fixture,
        &caller,
        PeerTool::ProposeSession {
            repository: Some(RepositoryId::try_from("db").unwrap()),
            title: "T".into(),
            prompt: "Do it".into(),
            base: None,
            suggested: settings_of(Some("copilot-private"), None),
        },
    );

    assert_eq!(
        answer,
        Err("unknown repository \"db\"; the repositories are: api".to_owned())
    );
    assert_eq!(proposals(&fixture.app, &caller), 0);
}

#[test]
fn propose_session_of_a_repository_it_is_given_is_checked_without_a_fallback() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let caller = attached(&mut fixture, &project, Scope::Project, 1);

    let answer = call(
        &mut fixture,
        &caller,
        propose_session(Some("api"), "t", "Do it"),
    );

    assert_eq!(
        answer,
        Err("unknown repository \"api\"; the repositories are: ".to_owned())
    );
    assert!(fixture.app.no_proposals());
}

#[test]
fn a_project_wide_session_that_is_no_orchestrator_proposes_in_the_first_repository_below_the_root()
{
    let dir = project_dir(&["api", "web"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let caller = attached(&mut fixture, &project, Scope::Project, 1);
    fixture
        .app
        .change_session(caller.clone(), |plain| plain.role = Role::Plain)
        .unwrap();
    let path = partitur_process::canonical(dir.path()).unwrap();
    fixture.app.sessions.update_project(&project, |opened| {
        opened.repositories.insert(
            0,
            crate::project::Repository {
                id: RepositoryId::try_from("root").unwrap(),
                path: at(path),
                name: "root".into(),
                instruction_files: Vec::new(),
                is_root: true,
            },
        );
    });

    let answer = call(&mut fixture, &caller, propose_session(None, "t", "Do it"));

    assert_eq!(answer, Ok(PROPOSAL_RECORDED.to_owned()));
    let (_, children) = proposal(&fixture.app, &caller);
    assert_eq!(
        children[0].repository,
        RepositoryId::try_from("api").unwrap()
    );
}

#[test]
fn two_rows_for_a_proposed_session_are_refused_before_the_proposal_is_checked() {
    let rows = || {
        vec![
            choice("api", "Do the rest", "Follow-up", false),
            choice("api", "Another", "Second", false),
        ]
    };
    let one_row = |error: &AppError| {
        let AppError::InvalidChildren(problem) = error else {
            return false;
        };
        problem == "a proposed session has one row"
    };

    // Before the proposal is looked up.
    let mut unknown = proposer();
    let error = unknown
        .fixture
        .app
        .approve_proposal(unknown.session.clone(), ProposalId::new(), rows())
        .unwrap_err();
    assert!(one_row(&error), "{error:?}");

    // Before the proposer is found archived.
    let mut archived = proposer();
    archived
        .fixture
        .app
        .archive(archived.session.clone())
        .unwrap();
    let error = archived
        .fixture
        .app
        .approve_proposal(archived.session.clone(), archived.proposal.clone(), rows())
        .unwrap_err();
    assert!(one_row(&error), "{error:?}");

    // Before the approval in flight refuses another.
    let mut approving = proposer();
    let api = approving
        .fixture
        .app
        .session(&approving.session)
        .unwrap()
        .cwd
        .clone();
    approving.fixture.git.add_repository(
        api.clone(),
        crate::testing::repo_info(&api, "main", &["main"], &[]),
    );
    let mut row = choice("api", "Do the rest", "Follow-up", false);
    row.branch.mode = BranchMode::Worktree;
    row.branch.branch = "feat/y".into();
    let (session, proposal) = (approving.session.clone(), approving.proposal.clone());
    approving
        .fixture
        .app
        .check_split(&session, &proposal, std::slice::from_ref(&row))
        .unwrap();
    assert!(crate::testing::settle(&mut approving.fixture.app, &approving.fixture.git).is_empty());
    answer_files(&mut approving.fixture);
    let pending = approving
        .fixture
        .app
        .approve_proposal(session.clone(), proposal.clone(), vec![row])
        .unwrap();
    assert_eq!(pending, Approval::Pending);
    let error = approving
        .fixture
        .app
        .approve_proposal(session, proposal, rows())
        .unwrap_err();
    assert!(one_row(&error), "{error:?}");
    assert!(crate::testing::settle(&mut approving.fixture.app, &approving.fixture.git).is_empty());
    answer_files(&mut approving.fixture);
}
