#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::Arc;

use super::*;
use crate::Role;
use crate::app::test_support::{backend_id, merge_or_pr, stored_session};
use crate::backend::ChildWait;
use crate::child_settings::{ChildSettings, ProposedSettings};
use crate::drawing::DrawingKind;
use crate::ids::{ProjectId, QuestionId};
use crate::project::Project;
use crate::session::Fold;
use crate::tool_call::PeerTool;
use crate::transcript::Transcript;
use crate::workflow::{ModuleEvent, bmad_v6_12, superpowers_v7};

/// A project without repositories.
fn project() -> Project {
    Project {
        id: ProjectId::new(),
        root: PathBuf::from("/work/shop"),
        name: "shop".into(),
        repositories: Vec::new(),
        instruction_files: Vec::new(),
        closed: false,
        fold: Fold::Open,
    }
}

fn api() -> RepositoryId {
    RepositoryId::try_from("api").unwrap()
}

/// The components a [`ToolQuery`] reads, built directly.
#[derive(Default)]
struct World {
    sessions: Sessions,
    agents: Agents,
    transcripts: Transcripts,
}

impl World {
    fn query(&self) -> ToolQuery<'_> {
        ToolQuery::new(&self.sessions, &self.agents, &self.transcripts)
    }

    /// Adds a session with `role`, attached when `attached` is set, and returns its id.
    fn add(&mut self, role: Role, attached: bool) -> SessionId {
        let mut session = stored_session(&project(), "Session", 1);
        session.role = role;
        let id = session.id.clone();
        self.sessions.add(session);
        if attached {
            self.agents.attached(&id);
        }
        id
    }

    /// Adds an attached orchestrator and returns its id.
    fn orchestrator(&mut self) -> SessionId {
        self.add(Role::Orchestrator, true)
    }

    /// Adds an attached child of `parent` and returns its id.
    fn child_of(&mut self, parent: &SessionId) -> SessionId {
        self.add(
            Role::Child {
                parent: parent.clone(),
            },
            true,
        )
    }

    /// Opens a question of `session`.
    fn ask(&mut self, session: &SessionId) {
        self.sessions.update(session, |asking| {
            asking.question = Some(QuestionId::new());
        });
    }

    /// Lets `session` work in the repository `api`.
    fn in_repository(&mut self, session: &SessionId) {
        self.sessions.update(session, |working| {
            working.scope = Scope::Repository(api());
        });
    }

    /// Makes the transcript of `session` loaded.
    fn load(&mut self, session: &SessionId) {
        self.transcripts.loaded(session, Transcript::default());
    }
}

fn get_result_of(child: &SessionId) -> PartiturTool {
    PartiturTool::Orchestrator(OrchestratorTool::GetChildResult {
        child: child.clone(),
    })
}

fn list_children() -> PartiturTool {
    PartiturTool::Orchestrator(OrchestratorTool::ListChildren)
}

fn propose_title() -> PartiturTool {
    PartiturTool::Session(SessionTool::ProposeTitle {
        title: "Better".into(),
    })
}

fn rename(session: Option<SessionId>) -> PartiturTool {
    PartiturTool::Session(SessionTool::Rename {
        title: "Better".into(),
        session,
    })
}

fn start_run() -> PartiturTool {
    PartiturTool::Workflow(ModuleEvent::from(bmad_v6_12::Event::StartRun {
        topic: "Invoices".into(),
        path: bmad_v6_12::RunPath::Epic,
    }))
}

fn finish_workflow() -> PartiturTool {
    PartiturTool::Workflow(ModuleEvent::from(bmad_v6_12::Event::FinishWorkflow {
        outcome: None,
    }))
}

#[test]
fn a_deleted_caller_is_refused_before_an_unknown_one() {
    let mut world = World::default();
    let gone = SessionId::new();
    world.sessions.mark_deleted(gone.clone());

    assert_eq!(world.query().caller_role(&gone), Err(DELETED_SESSION));
}

#[test]
fn an_unknown_caller_is_refused() {
    let world = World::default();

    assert_eq!(
        world.query().caller_role(&SessionId::new()),
        Err("unknown session")
    );
}

#[test]
fn a_caller_that_is_not_attached_is_refused_as_unknown() {
    let mut world = World::default();
    let detached = world.add(Role::Plain, false);

    assert_eq!(world.query().caller_role(&detached), Err("unknown session"));
}

#[test]
fn an_attached_caller_has_its_role() {
    let mut world = World::default();
    let plain = world.add(Role::Plain, true);
    let parent = world.orchestrator();
    let child = world.child_of(&parent);
    let query = world.query();

    assert_eq!(query.caller_role(&plain), Ok(ToolRole::Plain));
    assert_eq!(query.caller_role(&parent), Ok(ToolRole::Orchestrator));
    assert_eq!(query.caller_role(&child), Ok(ToolRole::Child));
}

#[test]
fn an_unknown_callers_refusal_is_the_answer_for_a_tool() {
    let world = World::default();

    assert_eq!(
        world.query().refusal(&SessionId::new(), &list_children()),
        Some("unknown session")
    );
}

#[test]
fn a_tool_the_callers_role_is_refused_is_refused_with_its_text() {
    let mut world = World::default();
    let plain = world.add(Role::Plain, true);
    let parent = world.orchestrator();
    let child = world.child_of(&parent);
    let propose = PartiturTool::Peers(PeerTool::ProposeSession {
        repository: None,
        title: String::new(),
        prompt: "Go".into(),
        base: None,
        suggested: crate::proposal_settings::Suggested::default(),
    });
    let query = world.query();

    assert_eq!(
        query.refusal(&plain, &list_children()),
        Some(NOT_AN_ORCHESTRATOR)
    );
    assert_eq!(
        query.refusal(&child, &propose),
        Some("a child cannot start sessions; ask your orchestrator")
    );
}

#[test]
fn only_an_orchestrator_reports_a_run_or_renames_another_session() {
    let mut world = World::default();
    let plain = world.add(Role::Plain, true);
    let parent = world.orchestrator();
    let child = world.child_of(&parent);
    let query = world.query();

    assert_eq!(
        query.refusal(&plain, &start_run()),
        Some(NOT_AN_ORCHESTRATOR)
    );
    assert_eq!(
        query.refusal(&child, &start_run()),
        Some(NOT_AN_ORCHESTRATOR)
    );
    assert_eq!(
        query.refusal(&plain, &rename(Some(child.clone()))),
        Some(NOT_AN_ORCHESTRATOR)
    );
    assert_eq!(query.refusal(&parent, &start_run()), None);
    assert_eq!(query.refusal(&parent, &rename(Some(child.clone()))), None);
    assert_eq!(query.refusal(&plain, &rename(None)), None);
}

#[test]
fn a_tool_without_a_name_is_taken_from_every_session() {
    let mut world = World::default();
    let plain = world.add(Role::Plain, true);
    let parent = world.orchestrator();
    let child = world.child_of(&parent);
    let report =
        PartiturTool::Workflow(ModuleEvent::from(superpowers_v7::Event::StartBrainstorming));
    let query = world.query();

    assert_eq!(report.name(), None);
    for caller in [&plain, &parent, &child] {
        assert_eq!(query.refusal(caller, &report), None);
        assert_eq!(query.refusal(caller, &finish_workflow()), None);
    }
}

#[test]
fn an_unknown_child_is_refused() {
    let mut world = World::default();
    let parent = world.orchestrator();
    let stranger = SessionId::new();

    assert_eq!(
        world.query().check_child(&parent, &stranger),
        Err(format!("unknown child {stranger}"))
    );
}

#[test]
fn another_orchestrators_child_is_refused() {
    let mut world = World::default();
    let parent = world.orchestrator();
    let other = world.orchestrator();
    let theirs = world.child_of(&other);

    assert_eq!(
        world.query().check_child(&parent, &theirs),
        Err(format!("{theirs} is not a child of this session"))
    );
}

#[test]
fn an_own_child_passes() {
    let mut world = World::default();
    let parent = world.orchestrator();
    let child = world.child_of(&parent);

    assert_eq!(world.query().check_child(&parent, &child), Ok(()));
}

#[test]
fn get_child_result_waits_for_its_childs_transcript() {
    let mut world = World::default();
    let parent = world.orchestrator();
    let child = world.child_of(&parent);

    assert_eq!(
        world.query().unloaded_for(&parent, &get_result_of(&child)),
        Some(child.clone())
    );
    world.load(&child);
    assert_eq!(
        world.query().unloaded_for(&parent, &get_result_of(&child)),
        None
    );
}

#[test]
fn get_child_result_waits_for_no_transcript_of_a_session_that_is_not_its_child() {
    let mut world = World::default();
    let parent = world.orchestrator();
    let other = world.orchestrator();
    let theirs = world.child_of(&other);

    assert_eq!(
        world.query().unloaded_for(&parent, &get_result_of(&theirs)),
        None
    );
}

#[test]
fn list_children_waits_for_the_first_child_with_a_question_open() {
    let mut world = World::default();
    let parent = world.orchestrator();
    let quiet = world.child_of(&parent);
    let first = world.child_of(&parent);
    let second = world.child_of(&parent);
    for child in [&quiet, &first, &second] {
        world.in_repository(child);
    }
    world.ask(&first);
    world.ask(&second);

    assert_eq!(
        world.query().unloaded_for(&parent, &list_children()),
        Some(first.clone())
    );
    world.load(&first);
    assert_eq!(
        world.query().unloaded_for(&parent, &list_children()),
        Some(second.clone())
    );
    world.load(&second);
    assert_eq!(world.query().unloaded_for(&parent, &list_children()), None);
    assert!(world.transcripts.get(&quiet).is_none());
}

#[test]
fn list_children_waits_only_for_a_child_it_lists() {
    let mut world = World::default();
    let parent = world.orchestrator();
    let project_wide = world.child_of(&parent);
    let in_repository = world.child_of(&parent);
    world.in_repository(&in_repository);
    world.ask(&project_wide);
    world.ask(&in_repository);

    assert_eq!(
        world.query().unloaded_for(&parent, &list_children()),
        Some(in_repository.clone())
    );
    world.load(&in_repository);
    assert_eq!(world.query().unloaded_for(&parent, &list_children()), None);
    assert!(world.transcripts.get(&project_wide).is_none());
}

#[test]
fn list_children_waits_for_no_child_without_a_question() {
    let mut world = World::default();
    let parent = world.orchestrator();
    world.child_of(&parent);

    assert_eq!(world.query().unloaded_for(&parent, &list_children()), None);
}

#[test]
fn propose_title_waits_for_the_callers_parent() {
    let mut world = World::default();
    let parent = world.orchestrator();
    let child = world.child_of(&parent);

    assert_eq!(
        world.query().unloaded_for(&child, &propose_title()),
        Some(parent.clone())
    );
    world.load(&parent);
    assert_eq!(world.query().unloaded_for(&child, &propose_title()), None);
}

#[test]
fn propose_title_waits_for_no_parent_that_does_not_exist() {
    let mut world = World::default();
    let orphan = world.child_of(&SessionId::new());

    assert_eq!(world.query().unloaded_for(&orphan, &propose_title()), None);
}

#[test]
fn no_other_tool_waits_for_a_transcript() {
    let mut world = World::default();
    let parent = world.orchestrator();
    let child = world.child_of(&parent);
    world.ask(&child);

    assert_eq!(
        world.query().unloaded_for(
            &parent,
            &PartiturTool::Orchestrator(OrchestratorTool::CancelChild {
                child: child.clone()
            })
        ),
        None
    );
    assert_eq!(world.query().unloaded_for(&parent, &rename(None)), None);
}

#[test]
fn listed_children_are_the_direct_children_in_a_repository_in_order() {
    let mut world = World::default();
    let parent = world.orchestrator();
    let first = world.child_of(&parent);
    let project_wide = world.child_of(&parent);
    let other = world.orchestrator();
    let theirs = world.child_of(&other);
    let second = world.child_of(&parent);
    for child in [&first, &theirs, &second] {
        world.sessions.update(child, |working| {
            working.scope = Scope::Repository(api());
        });
    }

    let listed: Vec<&SessionId> = world
        .query()
        .listed_children(&parent)
        .into_iter()
        .map(|(child, repository)| {
            assert_eq!(repository, &api());
            &child.id
        })
        .collect();

    assert_eq!(listed, [&first, &second]);
    assert!(!listed.contains(&&project_wide));
}

fn drawing(markup: &str) -> Drawing {
    Drawing {
        kind: DrawingKind::Svg,
        markup: Arc::from(markup),
    }
}

#[test]
fn a_blank_drawing_is_empty() {
    assert_eq!(checked_drawing(&drawing("")), Err(EMPTY));
    assert_eq!(checked_drawing(&drawing(" \n\t ")), Err(EMPTY));
}

#[test]
fn a_drawing_up_to_the_limit_is_shown_and_one_byte_more_is_too_large() {
    assert_eq!(
        checked_drawing(&drawing(&"x".repeat(MAX_DRAWING_BYTES))),
        Ok(())
    );
    assert_eq!(
        checked_drawing(&drawing(&"x".repeat(MAX_DRAWING_BYTES + 1))),
        Err(TOO_LARGE)
    );
}

#[test]
fn a_blank_drawing_over_the_limit_is_empty() {
    assert_eq!(
        checked_drawing(&drawing(&" ".repeat(MAX_DRAWING_BYTES + 1))),
        Err(EMPTY)
    );
}

/// A read `child_send` must not make on the path under test.
fn unread() -> Result<bool, AppError> {
    panic!("read on a path that does not read it")
}

fn checkpoint() -> (ModuleId, GateKind) {
    (
        ModuleId::SuperpowersV7,
        GateKind::new(superpowers_v7::CHECKPOINT),
    )
}

fn refused(send: Result<ChildSend, AppError>) -> String {
    match send.unwrap() {
        ChildSend::Refuse(text) => text,
        other => panic!("not refused: {other:?}"),
    }
}

#[test]
fn a_plain_prompt_to_a_child_with_neither_question_nor_gate_is_delivered() {
    let child = SessionId::new();

    let send = child_send(&child, "Go on", None, false, None, unread, unread);

    assert_eq!(send.unwrap(), ChildSend::Deliver);
}

#[test]
fn a_child_still_in_its_turn_refuses_before_its_wait_is_read() {
    let child = SessionId::new();

    let send = child_send(&child, "Go on", None, true, None, || Ok(true), unread);

    assert_eq!(refused(send), format!("child {child} is still in its turn"));
}

#[test]
fn a_failed_read_of_the_turn_is_returned() {
    let child = SessionId::new();

    let send = child_send(
        &child,
        "Go on",
        None,
        true,
        None,
        || Err(AppError::UnknownSession(child.clone())),
        unread,
    );

    assert!(matches!(send, Err(AppError::UnknownSession(_))));
}

#[test]
fn a_failed_read_of_the_reported_wait_is_returned() {
    let child = SessionId::new();

    let send = child_send(
        &child,
        "Go on",
        None,
        true,
        None,
        || Ok(false),
        || Err(AppError::UnknownSession(child.clone())),
    );

    assert!(matches!(send, Err(AppError::UnknownSession(_))));
}

#[test]
fn a_question_whose_wait_was_not_reported_refuses_with_the_questions_text() {
    let child = SessionId::new();

    let send = child_send(
        &child,
        "Merge",
        None,
        true,
        Some(checkpoint()),
        || Ok(false),
        || Ok(false),
    );

    assert_eq!(
        refused(send),
        format!("child {child} now asks another question; it reaches you as a child waits prompt")
    );
}

#[test]
fn a_gate_whose_wait_was_not_reported_refuses_with_the_gates_text() {
    let child = SessionId::new();

    let send = child_send(
        &child,
        "",
        Some(GateDecision::Approve),
        false,
        Some(checkpoint()),
        || Ok(false),
        || Ok(false),
    );

    assert_eq!(
        refused(send),
        format!(
            "child {child} now waits at its checkpoint; that wait reaches you as a child waits \
             prompt"
        )
    );
}

#[test]
fn a_wait_not_reported_without_question_or_gate_falls_through() {
    let child = SessionId::new();

    let send = child_send(
        &child,
        "",
        Some(GateDecision::Approve),
        false,
        None,
        || Ok(false),
        || Ok(false),
    );

    assert_eq!(refused(send), format!("child {child} has no open gate"));
}

#[test]
fn a_decision_for_a_question_is_refused() {
    let child = SessionId::new();

    let send = child_send(
        &child,
        "Merge",
        Some(GateDecision::Approve),
        true,
        Some(checkpoint()),
        || Ok(false),
        || Ok(true),
    );

    assert_eq!(
        refused(send),
        format!("child {child} asks a question; answer it with a prompt and no decision")
    );
}

#[test]
fn a_decision_without_a_gate_is_refused() {
    let child = SessionId::new();

    let send = child_send(
        &child,
        "More tests",
        Some(GateDecision::Changes),
        false,
        None,
        || Ok(false),
        || Ok(true),
    );

    assert_eq!(refused(send), format!("child {child} has no open gate"));
}

#[test]
fn a_gate_without_a_decision_is_refused() {
    let child = SessionId::new();

    let send = child_send(
        &child,
        "Go on",
        None,
        false,
        Some(checkpoint()),
        || Ok(false),
        || Ok(true),
    );

    assert_eq!(
        refused(send),
        format!("child {child} waits at its checkpoint; send decision \"approve\" or \"changes\"")
    );
}

#[test]
fn an_approval_starts_with_the_approval_text_and_the_prompt_after_a_blank_line() {
    let child = SessionId::new();
    let approve = |prompt| {
        child_send(
            &child,
            prompt,
            Some(GateDecision::Approve),
            false,
            Some(checkpoint()),
            || Ok(false),
            || Ok(true),
        )
        .unwrap()
    };

    assert_eq!(
        approve(" "),
        ChildSend::Start {
            text: "Continue.".into(),
            by: GateCloser::Approve,
            answers_question: false,
        }
    );
    assert_eq!(
        approve("Mind the tests"),
        ChildSend::Start {
            text: "Continue.\n\nMind the tests".into(),
            by: GateCloser::Approve,
            answers_question: false,
        }
    );
}

#[test]
fn a_request_for_changes_starts_with_the_change_prefix() {
    let child = SessionId::new();

    let send = child_send(
        &child,
        "more tests",
        Some(GateDecision::Changes),
        false,
        Some(checkpoint()),
        || Ok(false),
        || Ok(true),
    );

    assert_eq!(
        send.unwrap(),
        ChildSend::Start {
            text: "Before continuing: more tests".into(),
            by: GateCloser::Prompt,
            answers_question: false,
        }
    );
}

#[test]
fn a_prompt_for_a_question_starts_with_the_prompt_and_answers_it() {
    let child = SessionId::new();

    let send = child_send(
        &child,
        "Merge",
        None,
        true,
        Some(checkpoint()),
        || Ok(false),
        || Ok(true),
    );

    assert_eq!(
        send.unwrap(),
        ChildSend::Start {
            text: "Merge".into(),
            by: GateCloser::Prompt,
            answers_question: true,
        }
    );
}

#[test]
fn a_sent_prompt_and_a_queued_one_are_answered_apart() {
    let child = SessionId::new();

    assert_eq!(
        sent_answer(&child, true),
        format!("prompt sent to child {child}")
    );
    assert_eq!(
        sent_answer(&child, false),
        format!("prompt queued for child {child}; it goes out when the child is free")
    );
}

#[test]
fn cancel_answers_name_the_child() {
    let child = SessionId::new();

    assert_eq!(
        cancel_requested(&child),
        format!("cancel requested for child {child}; its result follows as a child result")
    );
    assert_eq!(
        not_running(&child, Status::Idle),
        format!("child {child} is not running (idle)")
    );
}

#[test]
fn a_release_names_how_many_held_prompts_go_out_first() {
    let child = SessionId::new();

    assert_eq!(
        released_answer(&child, 1),
        format!(
            "child {child} held 1 earlier prompt since its turn was cancelled; it goes out now \
             and this one follows it"
        )
    );
    assert_eq!(
        released_answer(&child, 3),
        format!(
            "child {child} held 3 earlier prompts since its turn was cancelled; they go out now, \
             oldest first, and this one follows them"
        )
    );
}

#[test]
fn a_cancel_answer_names_the_prompts_it_dropped_only_when_there_were_any() {
    let answer = || "child c is not running (idle)".to_owned();

    assert_eq!(with_dropped(answer(), 0), answer());
    assert_eq!(
        with_dropped(answer(), 1),
        "child c is not running (idle); dropped 1 prompt you sent that had not gone out"
    );
    assert_eq!(
        with_dropped(answer(), 2),
        "child c is not running (idle); dropped 2 prompts you sent that had not gone out"
    );
}

fn waiting_state() -> ChildState {
    ChildState {
        step: Some("execute · task 4/11".into()),
        waits: Some(ChildWait::Question(merge_or_pr())),
    }
}

#[test]
fn a_working_child_has_its_result_follow() {
    let child = SessionId::new();

    assert_eq!(
        still_working(&child, Status::Running),
        format!("child {child} is still working (running); its result follows as a child result")
    );
}

#[test]
fn a_result_is_the_final_message_under_the_header_and_state_lines() {
    let child = SessionId::new();

    assert_eq!(
        child_result(&child, Status::Idle, &waiting_state(), "All done."),
        format!(
            "child {child} · idle\nexecute · task 4/11 · asks: Merge or PR?\n\
             options: Merge · PR\n\nAll done."
        )
    );
}

#[test]
fn a_failed_child_without_a_final_message_failed_without_one() {
    let child = SessionId::new();

    assert_eq!(
        child_result(
            &child,
            Status::Failed,
            &ChildState::default(),
            NO_FINAL_MESSAGE
        ),
        format!("child {child} failed without a final message")
    );
}

#[test]
fn any_other_child_without_a_final_message_has_no_result_yet() {
    let child = SessionId::new();

    assert_eq!(
        child_result(
            &child,
            Status::Idle,
            &ChildState::default(),
            NO_FINAL_MESSAGE
        ),
        format!("child {child} has no result yet (idle)")
    );
}

#[test]
fn a_child_line_names_the_child_and_where_it_stands() {
    let mut child = stored_session(&project(), "Auth", 1);
    child.status = Status::WaitingForYou;
    let gate = ChildState {
        step: None,
        waits: Some(ChildWait::Gate {
            word: "checkpoint".into(),
        }),
    };
    let plain = format!("- Auth · api · session {} · waiting for you", child.id);

    assert_eq!(
        child_line(&child, &api(), &ChildState::default(), false),
        plain
    );
    assert_eq!(
        child_line(&child, &api(), &gate, true),
        format!("{plain} · waits at its checkpoint · waits for user review")
    );
    child.title_source = TitleSource::Given;
    assert_eq!(
        child_line(&child, &api(), &gate, true),
        format!("{plain} · waits at its checkpoint · set by you · waits for user review")
    );
}

#[test]
fn the_children_list_has_its_lines_or_a_note() {
    assert_eq!(children_list(&[]), "no children yet");
    assert_eq!(
        children_list(&["- a".to_owned(), "- b".to_owned()]),
        "children:\n- a\n- b"
    );
}

#[test]
fn configure_refusals_name_the_child() {
    let child = SessionId::new();

    assert_eq!(archived_child(&child), format!("child {child} is archived"));
    assert_eq!(named_twice(&child), format!("{child} is named twice"));
}

/// The settings proposed for `child`.
fn settings_for(child: &SessionId) -> ProposedSettings {
    ProposedSettings {
        child: child.clone(),
        suggested: crate::proposal_settings::Suggested::default(),
    }
}

fn archive(world: &mut World, child: &SessionId) {
    world
        .sessions
        .update(child, |archived| {
            archived.archived = Some(crate::archive::Archived { at: 1 });
        })
        .unwrap();
}

#[test]
fn a_session_that_is_no_child_is_refused_alone() {
    let mut world = World::default();
    let parent = world.orchestrator();
    let stranger = world.add(Role::Plain, true);
    let unknown = SessionId::new();

    assert_eq!(
        world
            .query()
            .configure_refusal(&parent, &[settings_for(&stranger)]),
        Some(format!("{stranger} is not a child of this session"))
    );
    assert_eq!(
        world
            .query()
            .configure_refusal(&parent, &[settings_for(&unknown)]),
        Some(format!("unknown child {unknown}"))
    );
}

#[test]
fn an_archived_child_is_refused_alone() {
    let mut world = World::default();
    let parent = world.orchestrator();
    let child = world.child_of(&parent);
    archive(&mut world, &child);

    assert_eq!(
        world
            .query()
            .configure_refusal(&parent, &[settings_for(&child)]),
        Some(format!("child {child} is archived"))
    );
}

#[test]
fn a_child_named_twice_is_refused_alone() {
    let mut world = World::default();
    let parent = world.orchestrator();
    let child = world.child_of(&parent);

    assert_eq!(
        world
            .query()
            .configure_refusal(&parent, &[settings_for(&child), settings_for(&child)]),
        Some(format!("{child} is named twice"))
    );
}

#[test]
fn not_a_child_is_refused_before_archived() {
    let mut world = World::default();
    let parent = world.orchestrator();
    let stranger = world.add(Role::Plain, true);
    archive(&mut world, &stranger);

    assert_eq!(
        world
            .query()
            .configure_refusal(&parent, &[settings_for(&stranger)]),
        Some(format!("{stranger} is not a child of this session"))
    );
}

#[test]
fn archived_is_refused_before_named_twice() {
    let mut world = World::default();
    let parent = world.orchestrator();
    let child = world.child_of(&parent);
    archive(&mut world, &child);

    assert_eq!(
        world
            .query()
            .configure_refusal(&parent, &[settings_for(&child), settings_for(&child)]),
        Some(format!("child {child} is archived"))
    );
}

#[test]
fn a_later_childs_refusal_comes_after_an_earlier_clean_one() {
    let mut world = World::default();
    let parent = world.orchestrator();
    let clean = world.child_of(&parent);
    let archived = world.child_of(&parent);
    archive(&mut world, &archived);

    assert_eq!(
        world
            .query()
            .configure_refusal(&parent, &[settings_for(&clean), settings_for(&archived)]),
        Some(format!("child {archived} is archived"))
    );
}

#[test]
fn an_empty_list_is_refused() {
    let mut world = World::default();
    let parent = world.orchestrator();

    assert_eq!(
        world.query().configure_refusal(&parent, &[]),
        Some("configure_children needs at least one child".to_owned())
    );
}

#[test]
fn clean_children_are_not_refused() {
    let mut world = World::default();
    let parent = world.orchestrator();
    let first = world.child_of(&parent);
    let second = world.child_of(&parent);

    assert_eq!(
        world
            .query()
            .configure_refusal(&parent, &[settings_for(&first), settings_for(&second)]),
        None
    );
}

#[test]
fn a_suggestion_is_checked_against_the_pending_backend_else_the_childs_own() {
    let mut child = stored_session(&project(), "Auth", 1);

    assert_eq!(suggestion_backend(&child), &backend_id("claude"));
    child.pending_settings = Some(ChildSettings {
        backend: backend_id("codex"),
        model: None,
        effort: None,
        review: crate::ReviewMode::None,
    });
    assert_eq!(suggestion_backend(&child), &backend_id("codex"));
}

#[test]
fn a_call_that_is_not_refused_waits_for_the_transcript_it_reads() {
    let mut world = World::default();
    let parent = world.orchestrator();
    let child = world.child_of(&parent);

    assert_eq!(
        world.query().waits_for(&parent, &get_result_of(&child)),
        Some(child.clone())
    );
    world.load(&child);
    assert_eq!(
        world.query().waits_for(&parent, &get_result_of(&child)),
        None
    );
}

#[test]
fn a_refused_call_waits_for_no_transcript() {
    let mut world = World::default();
    let plain = world.add(Role::Plain, true);
    let child = world.child_of(&plain);

    assert!(
        world
            .query()
            .unloaded_for(&plain, &get_result_of(&child))
            .is_some()
    );
    assert_eq!(
        world.query().waits_for(&plain, &get_result_of(&child)),
        None
    );
}

#[test]
fn a_child_in_a_turn_works_and_its_queue_is_not_asked_about() {
    assert!(child_works(|| Ok(true), || panic!("asked")).unwrap());
}

#[test]
fn a_child_with_a_prompt_that_has_not_gone_out_works() {
    assert!(child_works(|| Ok(false), || true).unwrap());
    assert!(!child_works(|| Ok(false), || false).unwrap());
}

#[test]
fn a_child_whose_turn_cannot_be_told_fails() {
    let gone = SessionId::new();

    let works = child_works(|| Err(AppError::UnknownSession(gone.clone())), || true);

    assert!(matches!(works, Err(AppError::UnknownSession(id)) if id == gone));
}

#[test]
fn a_blank_prompt_to_a_child_is_refused_unless_it_comes_with_an_approval() {
    assert_eq!(
        blank_prompt_refusal(" \n", None),
        Some(SEND_TO_CHILD_NEEDS_PROMPT)
    );
    assert_eq!(
        blank_prompt_refusal("", Some(GateDecision::Changes)),
        Some(SEND_TO_CHILD_NEEDS_PROMPT)
    );
    assert_eq!(blank_prompt_refusal(" ", Some(GateDecision::Approve)), None);
    assert_eq!(blank_prompt_refusal("Go on", None), None);
}
