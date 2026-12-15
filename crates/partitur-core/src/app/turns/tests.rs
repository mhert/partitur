#![allow(clippy::unwrap_used)]

use super::*;
use crate::backend::TitleProposal;
use crate::ids::RepositoryId;

/// A wake with `text`.
fn wake(text: &str) -> Generated {
    Generated::Wake(text.into())
}

/// `child`'s proposal of the title `proposed`.
fn proposal(child: &SessionId, proposed: &str) -> Generated {
    Generated::TitleProposal(TitleProposal {
        child: child.clone(),
        repository: RepositoryId::try_from("api").unwrap(),
        title: "untitled".into(),
        proposed: proposed.into(),
        by_user: false,
    })
}

/// The prompts deferred for `session`, oldest first.
fn deferred(turns: &Turns, session: &SessionId) -> Vec<Generated> {
    turns.deferred(session).cloned().collect()
}

#[test]
fn an_unknown_session_reads_as_empty_and_taking_makes_no_entry() {
    let mut turns = Turns::default();
    let session = SessionId::new();
    assert!(!turns.was_stopped(&session));
    assert!(turns.deferred(&session).next().is_none());
    assert!(turns.take_origin(&session).is_none());
    assert!(turns.next(&session).is_none());
    assert!(turns.take_applied(&session).is_none());
    assert!(!turns.holds(&session));
}

#[test]
fn take_origin_gives_the_latest_origin_once() {
    let mut turns = Turns::default();
    let session = SessionId::new();
    turns.started(&session, TurnOrigin::User);
    turns.started(&session, TurnOrigin::Agent);

    assert_eq!(turns.take_origin(&session), Some(TurnOrigin::Agent));
    assert_eq!(turns.take_origin(&session), None);
}

#[test]
fn was_stopped_holds_after_stopped_until_a_turn_ends_otherwise() {
    let mut turns = Turns::default();
    let (session, other) = (SessionId::new(), SessionId::new());
    turns.stopped(&session);
    assert!(turns.was_stopped(&session));
    assert!(!turns.was_stopped(&other));

    turns.ended_otherwise(&session);
    assert!(!turns.was_stopped(&session));
}

#[test]
fn ended_otherwise_makes_an_entry_that_is_not_stopped() {
    let mut turns = Turns::default();
    let session = SessionId::new();
    turns.ended_otherwise(&session);
    assert!(!turns.was_stopped(&session));
    assert!(turns.holds(&session));
}

#[test]
fn defer_appends_in_arrival_order() {
    let mut turns = Turns::default();
    let session = SessionId::new();
    turns.defer(&session, wake("first"));
    turns.defer(&session, wake("second"));

    assert_eq!(
        deferred(&turns, &session),
        vec![wake("first"), wake("second")]
    );
}

#[test]
fn deferred_is_empty_for_a_session_whose_entry_holds_no_prompt() {
    let mut turns = Turns::default();
    let session = SessionId::new();
    turns.started(&session, TurnOrigin::User);

    assert!(turns.holds(&session));
    assert_eq!(turns.deferred(&session).count(), 0);
}

#[test]
fn deferred_reads_the_prompts_of_its_own_session_only_in_arrival_order() {
    let mut turns = Turns::default();
    let (session, other) = (SessionId::new(), SessionId::new());
    turns.defer(&session, wake("first"));
    turns.defer(&other, wake("other"));
    turns.defer(&session, wake("second"));

    assert_eq!(
        turns.deferred(&session).collect::<Vec<_>>(),
        vec![&wake("first"), &wake("second")]
    );
}

#[test]
fn defer_replaces_the_prompt_it_supersedes_in_its_place() {
    let mut turns = Turns::default();
    let (session, child) = (SessionId::new(), SessionId::new());
    turns.defer(&session, proposal(&child, "old"));
    turns.defer(&session, wake("after"));
    turns.defer(&session, proposal(&child, "new"));

    assert_eq!(
        deferred(&turns, &session),
        vec![proposal(&child, "new"), wake("after")]
    );
}

#[test]
fn next_takes_the_oldest_and_after_the_last_none_is_deferred_but_the_entry_stays() {
    let mut turns = Turns::default();
    let session = SessionId::new();
    turns.defer(&session, wake("first"));
    turns.defer(&session, wake("second"));

    assert_eq!(turns.next(&session), Some(wake("first")));
    assert_eq!(turns.next(&session), Some(wake("second")));
    assert!(turns.deferred(&session).next().is_none());
    assert_eq!(turns.next(&session), None);
    assert!(turns.holds(&session));
}

#[test]
fn drop_deferred_drops_only_what_matches() {
    let mut turns = Turns::default();
    let session = SessionId::new();
    turns.defer(&session, wake("keep"));
    turns.defer(&session, wake("drop"));
    turns.defer(&session, wake("also kept"));

    turns.drop_deferred(&session, |generated| *generated == wake("drop"));

    assert_eq!(
        deferred(&turns, &session),
        vec![wake("keep"), wake("also kept")]
    );
}

#[test]
fn drop_deferred_does_nothing_for_an_unknown_session() {
    let mut turns = Turns::default();
    let session = SessionId::new();
    turns.drop_deferred(&session, |_| true);
    assert!(!turns.holds(&session));
}

#[test]
fn settings_applied_replaces_the_line_and_take_applied_gives_it_once() {
    let mut turns = Turns::default();
    let session = SessionId::new();
    turns.settings_applied(&session, "old".into());
    turns.settings_applied(&session, "new".into());

    assert_eq!(turns.take_applied(&session), Some("new".to_owned()));
    assert_eq!(turns.take_applied(&session), None);
}

#[test]
fn keep_applied_keeps_a_line_only_when_none_is_kept() {
    let mut turns = Turns::default();
    let (session, other) = (SessionId::new(), SessionId::new());
    turns.settings_applied(&session, "newer".into());
    turns.keep_applied(&session, "older".into());
    turns.keep_applied(&other, "kept".into());

    assert_eq!(turns.take_applied(&session), Some("newer".to_owned()));
    assert_eq!(turns.take_applied(&other), Some("kept".to_owned()));
}

#[test]
fn forget_of_an_unknown_session_changes_nothing_of_another() {
    let mut turns = Turns::default();
    let (known, unknown) = (SessionId::new(), SessionId::new());
    turns.started(&known, TurnOrigin::User);
    turns.stopped(&known);
    turns.defer(&known, wake("waits"));
    turns.settings_applied(&known, "line".into());

    turns.forget(&unknown);

    assert!(!turns.holds(&unknown));
    assert!(turns.holds(&known));
    assert!(turns.was_stopped(&known));
    assert_eq!(deferred(&turns, &known), vec![wake("waits")]);
    assert_eq!(turns.take_applied(&known), Some("line".to_owned()));
    assert_eq!(turns.take_origin(&known), Some(TurnOrigin::User));
}

#[test]
fn forget_leaves_nothing_of_the_session_and_all_of_another() {
    let mut turns = Turns::default();
    let (session, other) = (SessionId::new(), SessionId::new());
    for held in [&session, &other] {
        turns.started(held, TurnOrigin::User);
        turns.stopped(held);
        turns.defer(held, wake("waits"));
        turns.settings_applied(held, "line".into());
    }

    turns.forget(&session);

    assert!(!turns.holds(&session));
    assert!(!turns.was_stopped(&session));
    assert!(turns.deferred(&session).next().is_none());
    assert!(turns.take_applied(&session).is_none());
    assert!(turns.take_origin(&session).is_none());
    assert!(turns.holds(&other));
    assert!(turns.was_stopped(&other));
    assert_eq!(deferred(&turns, &other), vec![wake("waits")]);
    assert_eq!(turns.take_applied(&other), Some("line".to_owned()));
    assert_eq!(turns.take_origin(&other), Some(TurnOrigin::User));
}
