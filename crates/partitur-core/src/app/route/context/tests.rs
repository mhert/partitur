#![allow(clippy::disallowed_methods)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::machine_path::MachinePath;
use crate::testing::at;
use std::fs;

use tempfile::TempDir;

use crate::app::test_support::{
    Fixture, answer_files, fixture, project_dir, prompts, saved, select,
};
use crate::backend::{AgentUpdate, BackendEvent, PromptContent, StopReason};
use crate::files::{FilesEvent, FilesQuery};
use crate::ids::{BackendSessionId, ProjectId, RepositoryId, SessionId};
use crate::instructions::InstructionScope;
use crate::session::Scope;
use crate::testing::{Call, apply_files};

/// A project with the repository `api`, whose root `AGENTS.md` holds `rules`, and a session
/// in `api` whose backend session was created; the read its attaching asked for has not been
/// answered.
struct Attached {
    fixture: Fixture,
    project: ProjectId,
    session: SessionId,
    dir: TempDir,
}

fn attached(rules: &str) -> Attached {
    let dir = project_dir(&["api"]);
    fs::write(dir.path().join("AGENTS.md"), rules).unwrap();
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let api = Scope::Repository(RepositoryId::try_from("api").unwrap());
    let session = fixture.app.new_session(project.clone(), api).unwrap();
    let (request, _, _) = crate::app::test_support::new_session_request(&fixture.backend);
    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: session.clone(),
            backend_session: BackendSessionId::new("b-1"),
            config: Vec::new(),
        })
        .unwrap();
    select(&mut fixture.app, &fixture.store, session.clone());
    Attached {
        fixture,
        project,
        session,
        dir,
    }
}

/// The paths of the instruction files the Env tab shows.
fn shown_files(fixture: &Fixture) -> Vec<MachinePath> {
    fixture
        .app
        .env_view()
        .unwrap()
        .instruction_files
        .into_iter()
        .map(|file| file.path)
        .collect()
}

#[test]
fn attaching_reads_the_sessions_files() {
    let mut attached = attached("rules");

    let queries = attached.fixture.files.queries();
    assert_eq!(
        queries[queries.len() - 2..],
        [
            FilesQuery::Read(at(attached.dir.path().join("AGENTS.md"))),
            FilesQuery::Read(at(attached.dir.path().join("api/AGENTS.md"))),
        ]
    );
    assert_eq!(attached.fixture.files.waiting(), 1);
    assert!(shown_files(&attached.fixture).is_empty());

    answer_files(&mut attached.fixture);

    assert_eq!(
        shown_files(&attached.fixture),
        [at(attached.dir.path().join("AGENTS.md"))]
    );
    let view = attached.fixture.app.env_view().unwrap();
    assert_eq!(view.instruction_files[0].scope, InstructionScope::Global);
}

#[test]
fn env_view_reads_no_files() {
    let mut attached = attached("rules");
    answer_files(&mut attached.fixture);
    let queries = attached.fixture.files.queries().len();

    for _ in 0..10 {
        attached.fixture.app.env_view().unwrap();
    }

    assert_eq!(attached.fixture.files.queries().len(), queries);
    assert_eq!(attached.fixture.files.waiting(), 0);
}

#[test]
fn showing_env_tab_refreshes_instructions() {
    let mut attached = attached("rules");
    answer_files(&mut attached.fixture);
    fs::write(attached.dir.path().join("api/AGENTS.md"), "api rules").unwrap();
    assert_eq!(shown_files(&attached.fixture).len(), 1);

    attached.fixture.app.set_env_open(true);

    assert_eq!(shown_files(&attached.fixture).len(), 1);
    answer_files(&mut attached.fixture);
    assert_eq!(
        shown_files(&attached.fixture),
        [
            at(attached.dir.path().join("AGENTS.md")),
            at(attached.dir.path().join("api/AGENTS.md"))
        ]
    );
}

#[test]
fn closing_the_env_tab_or_showing_it_without_a_session_reads_nothing() {
    let mut attached = attached("rules");
    answer_files(&mut attached.fixture);

    attached.fixture.app.set_env_open(false);
    assert_eq!(attached.fixture.files.waiting(), 0);

    let mut empty = fixture();
    empty.app.set_env_open(true);
    assert_eq!(empty.files.waiting(), 0);
}

#[test]
fn an_env_tab_read_saves_nothing_when_no_prompt_waits() {
    let mut attached = attached("rules");
    answer_files(&mut attached.fixture);
    let saves = attached.fixture.store.session_saves(&attached.project);

    attached.fixture.app.set_env_open(true);
    answer_files(&mut attached.fixture);

    assert_eq!(
        attached.fixture.store.session_saves(&attached.project),
        saves
    );
}

#[test]
fn first_prompt_waits_for_context() {
    let mut attached = attached("rules");
    answer_files(&mut attached.fixture);

    attached.fixture.app.submit_prompt("Fix it").unwrap();

    assert!(prompts(&attached.fixture.backend, &attached.session).is_empty());
    assert_eq!(attached.fixture.files.waiting(), 1);
    let view = attached.fixture.app.session_view().unwrap();
    assert!(view.running());
    answer_files(&mut attached.fixture);
    let sent = prompts(&attached.fixture.backend, &attached.session);
    assert_eq!(sent.len(), 1);
    assert!(
        sent[0].contains("\nrules\n</instructions>\n\nFix it"),
        "{sent:?}"
    );
    let session = saved(
        &attached.fixture.store,
        &attached.project,
        &attached.session,
    );
    assert!(session.instructions_injected);
}

#[test]
fn the_first_prompt_takes_the_files_as_they_are_when_it_is_sent() {
    let mut attached = attached("old rules");
    answer_files(&mut attached.fixture);
    fs::write(attached.dir.path().join("AGENTS.md"), "new rules").unwrap();

    attached.fixture.app.submit_prompt("Fix it").unwrap();
    answer_files(&mut attached.fixture);

    let sent = prompts(&attached.fixture.backend, &attached.session);
    assert!(sent[0].contains("new rules"), "{sent:?}");
    assert!(!sent[0].contains("old rules"), "{sent:?}");
}

#[test]
fn a_later_prompt_waits_for_nothing() {
    let mut attached = attached("rules");
    attached.fixture.app.submit_prompt("one").unwrap();
    answer_files(&mut attached.fixture);
    crate::app::test_support::send(
        &mut attached.fixture,
        &attached.session.clone(),
        crate::backend::AgentUpdate::TurnEnded(crate::backend::StopReason::EndTurn),
    );

    attached.fixture.app.submit_prompt("two").unwrap();

    assert_eq!(attached.fixture.files.waiting(), 0);
    assert_eq!(
        attached.fixture.backend.calls().last(),
        Some(&Call::Prompt {
            session: attached.session.clone(),
            content: vec![PromptContent::Text("two".into())],
        })
    );
}

#[test]
fn a_prompt_queued_before_the_session_attaches_is_read_for_once() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = fixture.app.new_session(project, Scope::Project).unwrap();
    let (request, _, _) = crate::app::test_support::new_session_request(&fixture.backend);
    fixture.app.submit_prompt("go").unwrap();

    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: session.clone(),
            backend_session: BackendSessionId::new("b-1"),
            config: Vec::new(),
        })
        .unwrap();

    // The read the prompt asked for is on its way, so attaching asks for no other.
    assert_eq!(fixture.files.waiting(), 1);
    assert!(prompts(&fixture.backend, &session).is_empty());
    answer_files(&mut fixture);
    assert_eq!(prompts(&fixture.backend, &session), ["go"]);
}

#[test]
fn only_the_latest_read_is_taken() {
    let mut attached = attached("rules");
    answer_files(&mut attached.fixture);
    attached.fixture.app.set_env_open(true);
    attached.fixture.app.submit_prompt("Fix it").unwrap();
    let events = attached.fixture.files.answer();
    assert_eq!(events.len(), 2);
    let mut events = events.into_iter();

    // The Env tab's read was superseded by the prompt's.
    let superseded = events.next().unwrap();
    assert_eq!(
        attached.fixture.app.apply_files_event(superseded).unwrap(),
        None
    );
    assert!(prompts(&attached.fixture.backend, &attached.session).is_empty());

    attached
        .fixture
        .app
        .apply_files_event(events.next().unwrap())
        .unwrap();
    assert_eq!(
        prompts(&attached.fixture.backend, &attached.session).len(),
        1
    );
}

#[test]
fn a_read_for_a_deleted_session_is_dropped() {
    let mut attached = attached("rules");
    attached
        .fixture
        .app
        .delete(attached.session.clone(), &[])
        .unwrap();

    let events = attached.fixture.files.answer();
    assert_eq!(events.len(), 1);
    for event in events {
        assert_eq!(attached.fixture.app.apply_files_event(event).unwrap(), None);
    }
    let errors = apply_files(&mut attached.fixture.app, &attached.fixture.files);
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
fn a_prompt_that_cannot_be_sent_when_the_read_arrives_is_reported() {
    let mut attached = attached("rules");
    attached.fixture.app.submit_prompt("Fix it").unwrap();
    attached.fixture.backend.fail_next_call();

    let errors = apply_files(&mut attached.fixture.app, &attached.fixture.files);

    assert!(
        matches!(errors[..], [crate::AppError::Backend(_)]),
        "{errors:?}"
    );
}

#[test]
fn an_answer_to_no_read_is_dropped() {
    let mut attached = attached("rules");
    answer_files(&mut attached.fixture);

    let stray = FilesEvent::Answered {
        request: crate::files::FilesRequestId(999),
        answers: Vec::new(),
    };

    assert_eq!(attached.fixture.app.apply_files_event(stray).unwrap(), None);
}

#[test]
fn the_env_view_tells_that_the_instructions_were_not_read_yet() {
    let mut attached = attached("rules");
    assert!(!attached.fixture.app.env_view().unwrap().instructions_read);

    answer_files(&mut attached.fixture);

    assert!(attached.fixture.app.env_view().unwrap().instructions_read);
    // A later read on its way keeps what the first one found.
    attached.fixture.app.set_env_open(true);
    let view = attached.fixture.app.env_view().unwrap();
    assert!(view.instructions_read);
    assert_eq!(view.instruction_files.len(), 1);
    answer_files(&mut attached.fixture);
}

#[test]
fn a_superseded_answer_arriving_after_the_newer_one_changes_nothing() {
    let mut attached = attached("rules");
    // What the first read found: the project's file only. Its answer is held back.
    let older = attached.fixture.files.answer();
    assert_eq!(older.len(), 1);
    fs::write(attached.dir.path().join("api/AGENTS.md"), "api rules").unwrap();
    attached.fixture.app.set_env_open(true);
    let newer = attached.fixture.files.answer();
    assert_eq!(newer.len(), 1);
    for event in newer {
        attached.fixture.app.apply_files_event(event).unwrap();
    }
    assert_eq!(shown_files(&attached.fixture).len(), 2);
    let saves = attached.fixture.store.session_saves(&attached.project);

    for event in older {
        assert_eq!(attached.fixture.app.apply_files_event(event).unwrap(), None);
    }

    assert_eq!(
        shown_files(&attached.fixture),
        [
            at(attached.dir.path().join("AGENTS.md")),
            at(attached.dir.path().join("api/AGENTS.md"))
        ]
    );
    assert_eq!(
        attached.fixture.store.session_saves(&attached.project),
        saves
    );
}

#[test]
fn a_read_for_a_deleted_session_sends_and_saves_nothing_for_its_waiting_prompt() {
    let mut attached = attached("rules");
    attached.fixture.app.submit_prompt("Fix it").unwrap();
    let project = attached.project.clone();
    attached
        .fixture
        .app
        .delete(attached.session.clone(), &[])
        .unwrap();
    let saves = attached.fixture.store.session_saves(&project);
    let calls = attached.fixture.backend.calls().len();

    let events = attached.fixture.files.answer();
    assert_eq!(events.len(), 2);
    for event in events {
        assert_eq!(attached.fixture.app.apply_files_event(event).unwrap(), None);
    }

    assert_eq!(attached.fixture.store.session_saves(&project), saves);
    assert_eq!(attached.fixture.backend.calls().len(), calls);
    assert!(prompts(&attached.fixture.backend, &attached.session).is_empty());
    assert!(!attached.fixture.app.holds_anything_for(&attached.session));
}

#[test]
fn a_prompt_that_does_not_carry_the_instructions_goes_out_while_a_read_is_on_its_way() {
    let mut attached = attached("rules");
    attached.fixture.app.submit_prompt("one").unwrap();
    answer_files(&mut attached.fixture);
    crate::app::test_support::send(
        &mut attached.fixture,
        &attached.session.clone(),
        AgentUpdate::TurnEnded(StopReason::EndTurn),
    );
    attached.fixture.app.set_env_open(true);
    assert_eq!(attached.fixture.files.waiting(), 1);

    attached.fixture.app.submit_prompt("two").unwrap();

    let sent = prompts(&attached.fixture.backend, &attached.session);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(sent[0].ends_with("one"), "{sent:?}");
    assert_eq!(sent[1], "two");
    assert_eq!(attached.fixture.files.waiting(), 1);
}

#[test]
fn a_read_arriving_before_the_session_attaches_sends_nothing_and_the_attach_reads_again() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = fixture
        .app
        .new_session(project.clone(), Scope::Project)
        .unwrap();
    let (request, _, _) = crate::app::test_support::new_session_request(&fixture.backend);
    fixture.app.submit_prompt("go").unwrap();
    let saves = fixture.store.session_saves(&project);

    answer_files(&mut fixture);

    // The prompt waited as the context arrived, so the session is saved; it is not attached,
    // so the prompt stays queued.
    assert!(prompts(&fixture.backend, &session).is_empty());
    assert_eq!(fixture.store.session_saves(&project), saves + 1);
    assert_eq!(fixture.files.waiting(), 0);

    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: session.clone(),
            backend_session: BackendSessionId::new("b-1"),
            config: Vec::new(),
        })
        .unwrap();

    // No read was on its way, so attaching asks for one, and the prompt waits for it.
    assert_eq!(fixture.files.waiting(), 1);
    assert!(prompts(&fixture.backend, &session).is_empty());
    answer_files(&mut fixture);
    assert_eq!(prompts(&fixture.backend, &session), ["go"]);
}

#[test]
fn a_read_arriving_while_a_model_change_waits_keeps_the_prompt_queued() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = fixture.app.new_session(project, Scope::Project).unwrap();
    let (request, _, _) = crate::app::test_support::new_session_request(&fixture.backend);
    fixture
        .app
        .change_session(session.clone(), |created| {
            created.model = Some(crate::ids::ConfigValueId::new("opus"));
        })
        .unwrap();
    fixture.app.submit_prompt("go").unwrap();
    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: session.clone(),
            backend_session: BackendSessionId::new("b-1"),
            config: crate::app::tests::agent_options("sonnet"),
        })
        .unwrap();
    assert_eq!(fixture.files.waiting(), 1);

    answer_files(&mut fixture);

    assert!(prompts(&fixture.backend, &session).is_empty());
    crate::app::test_support::send(
        &mut fixture,
        &session,
        AgentUpdate::ConfigOptions(crate::app::tests::agent_options("opus")),
    );
    assert_eq!(prompts(&fixture.backend, &session), ["go"]);
}

#[test]
fn deleting_a_session_with_a_context_leaves_nothing() {
    let mut attached = attached("rules");
    answer_files(&mut attached.fixture);
    assert!(attached.fixture.app.env_view().unwrap().instructions_read);

    attached
        .fixture
        .app
        .delete(attached.session.clone(), &[])
        .unwrap();

    assert!(!attached.fixture.app.holds_anything_for(&attached.session));
}

#[test]
fn deleting_a_session_with_a_read_on_its_way_leaves_nothing() {
    let mut attached = attached("rules");
    assert_eq!(attached.fixture.files.waiting(), 1);

    attached
        .fixture
        .app
        .delete(attached.session.clone(), &[])
        .unwrap();

    assert!(!attached.fixture.app.holds_anything_for(&attached.session));
}
