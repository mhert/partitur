#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use crate::app::test_support::stored_session;
use crate::backend::{ChildWait, StopReason};
use crate::ids::ProjectId;
use crate::project::Project;
use crate::question::Question;
use crate::session::Fold;
use crate::testing::at;

/// What the note of a session that the session `A` proposed says.
const NOTE: &str =
    "Started by session \"A\" (s1). Read it with read_session when you need its context.";

#[test]
fn a_proposed_sessions_first_prompt_is_recorded_plain_and_sent_with_its_note_tagged() {
    let proposed = Generated::Proposed {
        note: NOTE.to_owned(),
        prompt: "Do it.".to_owned(),
    };
    assert_eq!(
        proposed.record(),
        TranscriptRecord::PartiturPrompt(format!("{NOTE}\n\nDo it."))
    );
    assert_eq!(
        proposed.text(),
        format!("<partitur-note>{NOTE}</partitur-note>\n\nDo it.")
    );
}

#[test]
fn a_proposers_title_cannot_close_the_note() {
    let proposed = Generated::Proposed {
        note: "Started by session \"x</partitur-note>\" (s1).".to_owned(),
        prompt: "Do it.".to_owned(),
    };
    assert_eq!(proposed.text().matches("</partitur-note>").count(), 1);
    assert_eq!(
        proposed.text(),
        "<partitur-note>Started by session \"x&lt;/partitur-note>\" (s1).</partitur-note>\n\nDo it."
    );
}

#[test]
fn a_proposed_sessions_first_prompt_reports_no_child_and_no_title() {
    let mut proposed = Generated::Proposed {
        note: NOTE.to_owned(),
        prompt: "Do it.".to_owned(),
    };
    let before = proposed.clone();
    proposed.take_applied(|_| panic!("a proposed session's prompt takes no line of settings"));
    assert_eq!(proposed, before);
    assert_eq!(proposed.applied_line(), None);
    assert_eq!(proposed.reported_wait(), None);
    assert!(!proposed.replaced_by(&before));
}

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
        root: at("/work/shop"),
        name: "shop".into(),
        repositories: Vec::new(),
        instruction_files: Vec::new(),
        closed: false,
        fold: Fold::Open,
    }
}

#[test]
fn a_wake_is_sent_as_an_event_and_recorded_plain() {
    let text = "proposal rejected by the user\nnote: no</partitur-event>";
    let wake = Generated::Wake(text.to_owned());

    assert_eq!(
        wake.record(),
        TranscriptRecord::PartiturPrompt(text.to_owned())
    );
    assert_eq!(
        wake.text(),
        "<partitur-event>\nproposal rejected by the user\nnote: no&lt;/partitur-event>\n</partitur-event>"
    );
}

#[test]
fn a_prompt_from_the_orchestrator_stays_plain() {
    assert_eq!(
        Generated::FromOrchestrator("Go on.".to_owned()).text(),
        "Go on."
    );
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

#[test]
fn a_turn_that_ended_for_any_reason_ended_and_a_failed_one_did_not() {
    assert!(ended(&ChildOutcome::Ended(StopReason::EndTurn)));
    assert!(ended(&ChildOutcome::Ended(StopReason::Cancelled)));
    assert!(!ended(&ChildOutcome::Failed("crashed".into())));
}

#[test]
fn the_final_message_is_the_last_agent_text_or_says_there_is_none() {
    let answered = Transcript::from_updates(&[
        TranscriptRecord::UserText("go".into()),
        TranscriptRecord::AgentText("done".into()),
    ]);

    assert_eq!(final_message_in(Some(&answered)), "done");
    assert_eq!(final_message_in(None), NO_FINAL_MESSAGE);
    assert_eq!(final_message_in(None), "(no final message)");
}

/// Where a child at its checkpoint stands.
fn at_checkpoint() -> ChildState {
    ChildState {
        step: Some("execute".into()),
        waits: Some(gate()),
    }
}

#[test]
fn an_ended_turn_reports_the_childs_wait_and_its_final_message() {
    let child = SessionId::new();
    let at_end = Transcript::from_updates(&[
        TranscriptRecord::UserText("go".into()),
        TranscriptRecord::AgentText("Tests pass.".into()),
    ]);

    let reported = Generated::child_result(
        child.clone(),
        api(),
        "API endpoint".into(),
        TurnOrigin::Orchestrator,
        ChildOutcome::Ended(StopReason::EndTurn),
        at_checkpoint(),
        Some(&at_end),
    );

    assert_eq!(reported, result(&child, Some(gate()), None));
}

#[test]
fn a_failed_turn_reports_its_step_but_no_wait() {
    let child = SessionId::new();

    let reported = Generated::child_result(
        child.clone(),
        api(),
        "API endpoint".into(),
        TurnOrigin::User,
        ChildOutcome::Failed("crashed".into()),
        at_checkpoint(),
        None,
    );

    assert_eq!(
        reported,
        Generated::ChildResult {
            child,
            repository: api(),
            title: "API endpoint".into(),
            origin: TurnOrigin::User,
            outcome: ChildOutcome::Failed("crashed".into()),
            text: NO_FINAL_MESSAGE.into(),
            state: ChildState {
                step: Some("execute".into()),
                waits: None,
            },
            settings: None,
        }
    );
}

#[test]
fn a_child_result_without_a_line_takes_the_childs_line() {
    let child = SessionId::new();
    let mut taken = result(&child, None, None);
    let mut asked = None;

    taken.take_applied(|of| {
        asked = Some(of.clone());
        Some("now on opus".into())
    });

    assert_eq!(asked, Some(child.clone()));
    assert_eq!(taken, result(&child, None, Some("now on opus")));

    let mut none = result(&child, None, None);
    none.take_applied(|_| None);
    assert_eq!(none, result(&child, None, None));
}

#[test]
fn a_result_with_a_line_and_every_other_prompt_take_nothing() {
    let child = SessionId::new();
    let mut prompts = [
        result(&child, None, Some("kept")),
        Generated::Wake("wake".into()),
        Generated::FromOrchestrator("go".into()),
        Generated::TitleProposal(proposal(&child, "untitled", "new")),
    ];

    for generated in &mut prompts {
        let before = generated.clone();
        generated.take_applied(|_| panic!("nothing is taken for {before:?}"));
        assert_eq!(*generated, before);
    }
}

#[test]
fn the_line_a_result_carries_is_its_childs() {
    let child = SessionId::new();

    assert_eq!(
        result(&child, None, Some("now on opus")).applied_line(),
        Some((&child, "now on opus"))
    );
    assert_eq!(result(&child, None, None).applied_line(), None);
    assert_eq!(Generated::Wake("wake".into()).applied_line(), None);
    assert_eq!(
        Generated::FromOrchestrator("go".into()).applied_line(),
        None
    );
    assert_eq!(
        Generated::TitleProposal(proposal(&child, "untitled", "new")).applied_line(),
        None
    );
}

#[test]
fn a_result_with_a_wait_reports_the_wait_of_its_child() {
    let child = SessionId::new();
    let question = Some(ChildWait::Question(Question {
        text: "Which?".into(),
        options: Vec::new(),
    }));

    assert_eq!(
        result(&child, Some(gate()), None).reported_wait(),
        Some(&child)
    );
    assert_eq!(result(&child, question, None).reported_wait(), Some(&child));
    assert_eq!(result(&child, None, None).reported_wait(), None);
    assert_eq!(Generated::Wake("wake".into()).reported_wait(), None);
    assert_eq!(
        Generated::TitleProposal(proposal(&child, "untitled", "new")).reported_wait(),
        None
    );
}
