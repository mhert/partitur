#![allow(clippy::unwrap_used)]

use super::*;
use crate::ids::RepositoryId;
use crate::proposal_settings::Suggested;
use crate::record::TranscriptRecord;
use crate::session::TitleSource;
use crate::transcript::Transcript;

/// One proposed child, working in `repository` on `prompt`.
fn child(repository: &str, prompt: &str) -> ProposedChild {
    ProposedChild {
        repository: RepositoryId::try_from(repository).unwrap(),
        prompt: prompt.into(),
        title: prompt.into(),
        title_source: TitleSource::Given,
        base: None,
        suggested: Suggested::default(),
    }
}

/// New settings proposed for `child`.
fn settings(child: &SessionId) -> ProposedSettings {
    ProposedSettings {
        child: child.clone(),
        suggested: Suggested::default(),
    }
}

#[test]
fn a_proposal_holds_its_session_only() {
    let mut undecided = Undecided::default();
    let session = SessionId::new();
    let other = SessionId::new();

    undecided.proposed(&session, ProposalId::new(), vec![child("api", "fix it")]);

    assert!(undecided.any_of(&session));
    assert!(!undecided.any_of(&other));
    assert!(undecided.holds(&session));
    assert!(!undecided.is_empty());
}

#[test]
fn a_settings_proposal_holds_its_session_only() {
    let mut undecided = Undecided::default();
    let session = SessionId::new();
    let other = SessionId::new();

    undecided.settings_proposed(&session, ProposalId::new(), vec![settings(&other)]);

    assert!(undecided.any_of(&session));
    assert!(!undecided.any_of(&other));
    assert!(undecided.holds(&session));
    assert!(!undecided.is_empty());
}

#[test]
fn nothing_is_undecided_at_first() {
    let undecided = Undecided::default();
    let session = SessionId::new();

    assert!(undecided.is_empty());
    assert!(!undecided.any_of(&session));
    assert!(!undecided.holds(&session));
    assert!(undecided.proposals_of(&session).is_empty());
}

#[test]
fn deciding_takes_a_proposal_off_both_tables() {
    let mut undecided = Undecided::default();
    let session = SessionId::new();
    let proposal = ProposalId::new();
    undecided.proposed(&session, proposal.clone(), vec![child("api", "fix it")]);
    undecided.settings_proposed(&session, proposal.clone(), vec![settings(&session)]);

    undecided.decided(&session, &proposal);

    assert!(undecided.proposals_of(&session).is_empty());
    assert!(!undecided.has_settings(&session, &proposal));
    assert!(!undecided.any_of(&session));
    assert!(undecided.is_empty());
}

#[test]
fn deciding_one_proposal_keeps_the_others() {
    let mut undecided = Undecided::default();
    let session = SessionId::new();
    let decided = ProposalId::new();
    let kept = ProposalId::new();
    let settings_kept = ProposalId::new();
    undecided.proposed(&session, decided.clone(), vec![child("api", "fix it")]);
    undecided.proposed(&session, kept.clone(), vec![child("web", "style it")]);
    undecided.settings_proposed(&session, settings_kept.clone(), vec![settings(&session)]);

    undecided.decided(&session, &decided);

    assert_eq!(undecided.proposals_of(&session), [kept]);
    assert!(undecided.has_settings(&session, &settings_kept));
    assert!(undecided.any_of(&session));
}

#[test]
fn superseding_leaves_a_settings_proposal_with_the_same_id() {
    let mut undecided = Undecided::default();
    let session = SessionId::new();
    let proposal = ProposalId::new();
    undecided.proposed(&session, proposal.clone(), vec![child("api", "fix it")]);
    undecided.settings_proposed(&session, proposal.clone(), vec![settings(&session)]);

    undecided.superseded(&session, &proposal);

    assert!(undecided.proposals_of(&session).is_empty());
    assert!(undecided.children(&session, &proposal).is_empty());
    assert!(undecided.has_settings(&session, &proposal));
    assert!(undecided.any_of(&session));
}

#[test]
fn superseding_the_last_proposal_leaves_nothing() {
    let mut undecided = Undecided::default();
    let session = SessionId::new();
    let proposal = ProposalId::new();
    undecided.proposed(&session, proposal.clone(), vec![child("api", "fix it")]);

    undecided.superseded(&session, &proposal);

    assert!(!undecided.holds(&session));
    assert!(undecided.is_empty());
}

#[test]
fn proposals_of_lists_the_proposals_and_no_settings_proposals() {
    let mut undecided = Undecided::default();
    let session = SessionId::new();
    let first = ProposalId::new();
    let second = ProposalId::new();
    let settings_proposal = ProposalId::new();
    undecided.proposed(&session, first.clone(), vec![child("api", "fix it")]);
    undecided.proposed(&session, second.clone(), vec![child("web", "style it")]);
    undecided.settings_proposed(&session, settings_proposal, vec![settings(&session)]);
    undecided.proposed(
        &SessionId::new(),
        ProposalId::new(),
        vec![child("api", "x")],
    );

    let mut listed = undecided.proposals_of(&session);
    listed.sort_by_key(ToString::to_string);
    let mut expected = vec![first, second];
    expected.sort_by_key(ToString::to_string);

    assert_eq!(listed, expected);
}

#[test]
fn children_gives_the_recorded_children() {
    let mut undecided = Undecided::default();
    let session = SessionId::new();
    let proposal = ProposalId::new();
    let children = vec![child("api", "fix it"), child("web", "style it")];
    undecided.proposed(&session, proposal.clone(), children.clone());

    assert_eq!(undecided.children(&session, &proposal), children.as_slice());
}

#[test]
fn children_are_empty_for_an_unknown_proposal_or_session() {
    let mut undecided = Undecided::default();
    let session = SessionId::new();
    let proposal = ProposalId::new();
    undecided.proposed(&session, proposal.clone(), vec![child("api", "fix it")]);
    let settings_proposal = ProposalId::new();
    undecided.settings_proposed(
        &session,
        settings_proposal.clone(),
        vec![settings(&session)],
    );

    assert!(undecided.children(&session, &ProposalId::new()).is_empty());
    assert!(undecided.children(&session, &settings_proposal).is_empty());
    assert!(undecided.children(&SessionId::new(), &proposal).is_empty());
}

#[test]
fn has_settings_names_only_the_undecided_settings_proposals_of_the_session() {
    let mut undecided = Undecided::default();
    let session = SessionId::new();
    let settings_proposal = ProposalId::new();
    let proposal = ProposalId::new();
    undecided.settings_proposed(
        &session,
        settings_proposal.clone(),
        vec![settings(&session)],
    );
    undecided.proposed(&session, proposal.clone(), vec![child("api", "fix it")]);

    assert!(undecided.has_settings(&session, &settings_proposal));
    assert!(!undecided.has_settings(&session, &proposal));
    assert!(!undecided.has_settings(&SessionId::new(), &settings_proposal));
}

#[test]
fn forget_leaves_nothing_of_the_session_and_all_of_another() {
    let mut undecided = Undecided::default();
    let session = SessionId::new();
    let other = SessionId::new();
    let other_proposal = ProposalId::new();
    let other_settings = ProposalId::new();
    undecided.proposed(&session, ProposalId::new(), vec![child("api", "fix it")]);
    undecided.settings_proposed(&session, ProposalId::new(), vec![settings(&session)]);
    undecided.proposed(
        &other,
        other_proposal.clone(),
        vec![child("web", "style it")],
    );
    undecided.settings_proposed(&other, other_settings.clone(), vec![settings(&other)]);

    undecided.forget(&session);

    assert!(!undecided.holds(&session));
    assert!(undecided.proposals_of(&session).is_empty());
    assert_eq!(undecided.children(&other, &other_proposal).len(), 1);
    assert_eq!(undecided.proposals_of(&other), [other_proposal]);
    assert!(undecided.has_settings(&other, &other_settings));
}

#[test]
fn deciding_superseding_or_forgetting_what_is_unknown_changes_nothing() {
    let mut undecided = Undecided::default();
    let session = SessionId::new();
    let (proposal, settings_proposal) = (ProposalId::new(), ProposalId::new());
    undecided.proposed(&session, proposal.clone(), vec![child("api", "fix it")]);
    undecided.settings_proposed(
        &session,
        settings_proposal.clone(),
        vec![settings(&session)],
    );
    let (unknown_session, unknown_proposal) = (SessionId::new(), ProposalId::new());

    undecided.decided(&unknown_session, &proposal);
    undecided.superseded(&unknown_session, &proposal);
    undecided.forget(&unknown_session);
    undecided.decided(&session, &unknown_proposal);
    undecided.superseded(&session, &unknown_proposal);

    assert_eq!(undecided.proposals_of(&session), [proposal]);
    assert_eq!(undecided.settings_of(&session), [settings_proposal]);
}

/// A transcript in which each of `proposals` was proposed, in that order, and none decided.
fn proposed_in(proposals: &[ProposalId]) -> Transcript {
    let records: Vec<TranscriptRecord> = proposals
        .iter()
        .map(|id| TranscriptRecord::ChildrenProposed {
            id: id.clone(),
            children: vec![child("api", "fix it")],
        })
        .collect();
    Transcript::from_updates(&records)
}

#[test]
fn the_proposals_in_order_follow_the_transcript() {
    let mut undecided = Undecided::default();
    let session = SessionId::new();
    let proposals: Vec<ProposalId> = (0..6).map(|_| ProposalId::new()).collect();
    for proposal in proposals.iter().rev() {
        undecided.proposed(&session, proposal.clone(), vec![child("api", "fix it")]);
    }

    let ordered = undecided.proposals_in_order(&session, Some(&proposed_in(&proposals)));

    assert_eq!(ordered, proposals);
}

#[test]
fn a_proposal_the_transcript_does_not_hold_pending_comes_first() {
    let mut undecided = Undecided::default();
    let session = SessionId::new();
    let (first, second, missing) = (ProposalId::new(), ProposalId::new(), ProposalId::new());
    for proposal in [&second, &missing, &first] {
        undecided.proposed(&session, proposal.clone(), vec![child("api", "fix it")]);
    }

    let ordered = undecided.proposals_in_order(
        &session,
        Some(&proposed_in(&[first.clone(), second.clone()])),
    );

    assert_eq!(ordered, [missing, first, second]);
}

#[test]
fn without_a_loaded_transcript_the_proposals_come_in_no_particular_order() {
    let mut undecided = Undecided::default();
    let session = SessionId::new();
    let settings_proposal = ProposalId::new();
    let proposals: Vec<ProposalId> = (0..3).map(|_| ProposalId::new()).collect();
    for proposal in &proposals {
        undecided.proposed(&session, proposal.clone(), vec![child("api", "fix it")]);
    }
    undecided.settings_proposed(&session, settings_proposal, vec![settings(&session)]);

    let mut listed = undecided.proposals_in_order(&session, None);

    listed.sort_by_key(ToString::to_string);
    let mut expected = proposals;
    expected.sort_by_key(ToString::to_string);
    assert_eq!(listed, expected);
    assert!(
        undecided
            .proposals_in_order(&SessionId::new(), None)
            .is_empty()
    );
}

#[test]
fn the_pending_order_is_the_order_the_transcript_holds_its_pending_proposals_in() {
    let (first, decided, second, third) = (
        ProposalId::new(),
        ProposalId::new(),
        ProposalId::new(),
        ProposalId::new(),
    );
    let mut transcript = proposed_in(&[
        first.clone(),
        decided.clone(),
        second.clone(),
        third.clone(),
    ]);
    transcript.apply(&TranscriptRecord::ProposalDecided {
        id: decided,
        decision: crate::backend::Decision::Superseded,
    });

    assert_eq!(pending_order(Some(&transcript)), [&first, &second, &third]);
    assert!(pending_order(Some(&Transcript::default())).is_empty());
    assert!(pending_order(None).is_empty());
}

/// A loaded transcript holding the proposal `split` of one child and the settings proposal
/// `configure` for `child`, both undecided.
fn holding_both(split: &ProposalId, configure: &ProposalId, child: &SessionId) -> Transcript {
    Transcript::from_updates(&[
        TranscriptRecord::ChildrenProposed {
            id: split.clone(),
            children: vec![self::child("api", "fix it")],
        },
        TranscriptRecord::SettingsProposed {
            id: configure.clone(),
            children: vec![settings(child)],
        },
    ])
}

#[test]
fn a_proposal_of_either_kind_is_undecided_in_the_transcript_that_holds_it() {
    let (split, configure, child) = (ProposalId::new(), ProposalId::new(), SessionId::new());
    let transcript = holding_both(&split, &configure, &child);

    assert!(is_pending_in(Some(&transcript), &split));
    assert!(is_pending_in(Some(&transcript), &configure));
    assert!(!is_pending_in(Some(&transcript), &ProposalId::new()));
    assert!(!is_pending_in(None, &split));
}

#[test]
fn a_settings_proposal_is_found_with_its_rows_and_another_is_unknown() {
    let (split, configure, child) = (ProposalId::new(), ProposalId::new(), SessionId::new());
    let transcript = holding_both(&split, &configure, &child);

    assert_eq!(
        settings_proposal(Some(&transcript), &configure).unwrap(),
        [settings(&child)]
    );
    for (transcript, proposal) in [(Some(&transcript), &split), (None, &configure)] {
        assert!(matches!(
            settings_proposal(transcript, proposal),
            Err(AppError::UnknownProposal(id)) if id == *proposal
        ));
    }
}

#[test]
fn only_a_proposal_of_children_is_proposed_in_the_transcript_that_holds_it() {
    let (split, configure, child) = (ProposalId::new(), ProposalId::new(), SessionId::new());
    let transcript = holding_both(&split, &configure, &child);

    assert!(is_proposed_in(Some(&transcript), &split));
    assert!(!is_proposed_in(Some(&transcript), &configure));
    assert!(!is_proposed_in(Some(&transcript), &ProposalId::new()));
    assert!(!is_proposed_in(None, &split));
}
