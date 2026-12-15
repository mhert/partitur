#![allow(clippy::unwrap_used)]

use std::path::PathBuf;

use super::*;
use crate::app::test_support::stored_session;
use crate::backend::{ChildWait, StopReason};
use crate::ids::ProjectId;
use crate::project::Project;
use crate::question::Question;
use crate::session::Fold;

/// The repository `api`.
fn api() -> RepositoryId {
    RepositoryId::try_from("api").unwrap()
}

/// A result of `child` that waits for `waits`, carrying the line of settings `settings`.
fn result(child: &SessionId, waits: Option<ChildWait>, settings: Option<&str>) -> Generated {
    Generated::ChildResult {
        child: child.clone(),
        repository: api(),
        title: "API endpoint".into(),
        origin: TurnOrigin::Orchestrator,
        outcome: ChildOutcome::Ended(StopReason::EndTurn),
        text: "Tests pass.".into(),
        state: ChildState {
            step: Some("execute".into()),
            waits,
        },
        settings: settings.map(str::to_owned),
    }
}

/// A gate wait named `checkpoint`.
fn gate() -> ChildWait {
    ChildWait::Gate {
        word: "checkpoint".into(),
    }
}

/// `child`'s proposal of the title `proposed`, made while it was titled `title`.
fn proposal(child: &SessionId, title: &str, proposed: &str) -> TitleProposal {
    TitleProposal {
        child: child.clone(),
        repository: api(),
        title: title.into(),
        proposed: proposed.into(),
        by_user: false,
    }
}

/// A project to add sessions of.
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

#[test]
fn a_wake_is_recorded_as_a_partitur_prompt_and_sent_as_written() {
    let wake = Generated::Wake("children started".into());

    assert_eq!(
        wake.record(),
        TranscriptRecord::PartiturPrompt("children started".into())
    );
    assert_eq!(wake.text(), "children started");
}

#[test]
fn a_prompt_from_the_orchestrator_is_recorded_as_such_and_sent_as_written() {
    let prompt = Generated::FromOrchestrator("Add the endpoint".into());

    assert_eq!(
        prompt.record(),
        TranscriptRecord::OrchestratorPrompt("Add the endpoint".into())
    );
    assert_eq!(prompt.text(), "Add the endpoint");
}

#[test]
fn a_child_result_carries_its_line_of_settings_in_the_text_but_not_in_the_record() {
    let child = SessionId::new();
    let line = "settings · model opus";
    let generated = result(&child, Some(gate()), Some(line));
    let state = ChildState {
        step: Some("execute".into()),
        waits: Some(gate()),
    };

    assert_eq!(
        generated.record(),
        TranscriptRecord::ChildResult {
            child: child.clone(),
            repository: api(),
            title: "API endpoint".into(),
            origin: TurnOrigin::Orchestrator,
            outcome: ChildOutcome::Ended(StopReason::EndTurn),
            text: "Tests pass.".into(),
            state: state.clone(),
        }
    );
    assert_eq!(
        generated.text(),
        child_result_prompt(
            &child,
            &api(),
            "API endpoint",
            TurnOrigin::Orchestrator,
            &ChildOutcome::Ended(StopReason::EndTurn),
            &state,
            Some(line),
            "Tests pass.",
        )
    );
    assert!(generated.text().contains(line));
    assert!(!result(&child, Some(gate()), None).text().contains(line));
}

#[test]
fn a_title_proposal_is_recorded_as_proposed_and_sent_as_its_prompt() {
    let made = proposal(&SessionId::new(), "untitled", "API endpoint");
    let generated = Generated::TitleProposal(made.clone());

    assert_eq!(
        generated.record(),
        TranscriptRecord::TitleProposed(made.clone())
    );
    assert_eq!(generated.text(), title_proposal_prompt(&made));
}

#[test]
fn only_a_title_proposal_of_the_same_child_replaces_a_waiting_one() {
    let (child, other) = (SessionId::new(), SessionId::new());
    let older = Generated::TitleProposal(proposal(&child, "untitled", "old"));

    assert!(older.replaced_by(&Generated::TitleProposal(proposal(
        &child, "untitled", "new"
    ))));
    assert!(!older.replaced_by(&Generated::TitleProposal(proposal(
        &other, "untitled", "new"
    ))));
    assert!(!older.replaced_by(&Generated::Wake("new".into())));
    assert!(!older.replaced_by(&result(&child, None, None)));
    assert!(!Generated::Wake("old".into()).replaced_by(&Generated::Wake("new".into())));
    assert!(!result(&child, Some(gate()), None).replaced_by(&result(&child, Some(gate()), None)));
}

#[test]
fn a_wait_of_a_child_is_its_result_with_a_wait() {
    let (child, other) = (SessionId::new(), SessionId::new());
    let question = Some(ChildWait::Question(Question {
        text: "Merge or PR?".into(),
        options: Vec::new(),
    }));

    assert!(is_wait_of(&result(&child, Some(gate()), None), &child));
    assert!(is_wait_of(&result(&child, question, None), &child));
    assert!(!is_wait_of(&result(&child, None, None), &child));
    assert!(!is_wait_of(&result(&other, Some(gate()), None), &child));
    assert!(!is_wait_of(&Generated::Wake("wake".into()), &child));
    assert!(!is_wait_of(
        &Generated::TitleProposal(proposal(&child, "untitled", "new")),
        &child
    ));
}

#[test]
fn the_final_message_is_the_last_answer_since_the_latest_prompt() {
    let answered = Transcript::from_updates(&[
        TranscriptRecord::UserText("go".into()),
        TranscriptRecord::AgentText("first".into()),
        TranscriptRecord::Notice("note".into()),
        TranscriptRecord::AgentText("last".into()),
        TranscriptRecord::TurnEnded(StopReason::EndTurn),
    ]);

    assert_eq!(final_message(&answered), "last");
    assert_eq!(final_message(&Transcript::default()), NO_FINAL_MESSAGE);
}

#[test]
fn each_prompt_a_turn_starts_with_hides_the_answers_before_it() {
    let child = SessionId::new();
    let prompts = [
        TranscriptRecord::UserText("again".into()),
        TranscriptRecord::OrchestratorPrompt("again".into()),
        TranscriptRecord::PartiturPrompt("again".into()),
        result(&child, None, None).record(),
        TranscriptRecord::TitleProposed(proposal(&child, "untitled", "new")),
        TranscriptRecord::TurnStarted,
    ];
    for prompt in prompts {
        let transcript = Transcript::from_updates(&[
            TranscriptRecord::UserText("go".into()),
            TranscriptRecord::AgentText("earlier turn".into()),
            TranscriptRecord::TurnEnded(StopReason::EndTurn),
            prompt.clone(),
            TranscriptRecord::TurnEnded(StopReason::EndTurn),
        ]);

        assert!(
            transcript.entries().iter().any(starts_turn),
            "{prompt:?} adds no entry that starts a turn"
        );
        assert_eq!(final_message(&transcript), NO_FINAL_MESSAGE, "{prompt:?}");
    }
}

#[test]
fn a_refreshed_title_proposal_takes_the_childs_title_and_its_source() {
    let mut sessions = Sessions::default();
    let mut child = stored_session(&project(), "API endpoint", 1);
    child.title_source = TitleSource::Given;
    let id = child.id.clone();
    sessions.add(child);

    assert_eq!(
        refreshed(
            Generated::TitleProposal(proposal(&id, "untitled", "Orders API")),
            &sessions,
        ),
        Generated::TitleProposal(TitleProposal {
            title: "API endpoint".into(),
            by_user: true,
            ..proposal(&id, "untitled", "Orders API")
        })
    );
}

#[test]
fn a_refreshed_proposal_of_a_title_the_user_did_not_type_is_not_the_users() {
    for source in [TitleSource::Derived, TitleSource::Chosen] {
        let mut sessions = Sessions::default();
        let mut child = stored_session(&project(), "API endpoint", 1);
        child.title_source = source;
        let id = child.id.clone();
        sessions.add(child);
        let mut made = proposal(&id, "untitled", "Orders API");
        made.by_user = true;

        assert_eq!(
            refreshed(Generated::TitleProposal(made.clone()), &sessions),
            Generated::TitleProposal(TitleProposal {
                title: "API endpoint".into(),
                by_user: false,
                ..made
            }),
            "{source:?}"
        );
    }
}

#[test]
fn a_refreshed_proposal_of_a_gone_child_stays_as_it_is() {
    let made = Generated::TitleProposal(proposal(&SessionId::new(), "untitled", "Orders API"));

    assert_eq!(refreshed(made.clone(), &Sessions::default()), made);
}

#[test]
fn every_other_prompt_stays_as_it_is_when_refreshed() {
    let mut sessions = Sessions::default();
    let child = stored_session(&project(), "Orders API", 1);
    let id = child.id.clone();
    sessions.add(child);
    let unchanged = [
        Generated::Wake("wake".into()),
        Generated::FromOrchestrator("go".into()),
        result(&id, Some(gate()), Some("settings")),
    ];

    for generated in unchanged {
        assert_eq!(refreshed(generated.clone(), &sessions), generated);
    }
}
