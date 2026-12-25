#![allow(clippy::unwrap_used)]

use super::*;
use crate::app::test_support::{project_dir, stored_session};
use crate::testing::at;
use crate::testing::discovered;

/// A child titled "Auth" whose title came from `source`.
fn child(source: TitleSource) -> Session {
    let dir = project_dir(&[]);
    let mut child = stored_session(&discovered(&at(dir.path())), "Auth", 1);
    child.title_source = source;
    child
}

#[test]
fn a_proposal_carries_the_child_its_repository_its_title_and_the_proposed_one() {
    let child = child(TitleSource::Derived);
    let repository = RepositoryId::try_from("api").unwrap();

    assert_eq!(
        proposal(&child, &repository, "Auth endpoint".into()),
        TitleProposal {
            child: child.id.clone(),
            repository,
            title: "Auth".into(),
            proposed: "Auth endpoint".into(),
            by_user: false,
        }
    );
}

#[test]
fn a_proposal_says_the_user_typed_the_title_only_for_a_given_one() {
    let repository = RepositoryId::try_from("api").unwrap();
    for source in [
        TitleSource::Derived,
        TitleSource::Given,
        TitleSource::Chosen,
    ] {
        let child = child(source);

        assert_eq!(
            proposal(&child, &repository, "New".into()).by_user,
            source == TitleSource::Given,
            "{source:?}"
        );
    }
}

#[test]
fn the_answer_to_a_rename_names_the_old_and_the_new_title() {
    assert_eq!(
        renamed_answer("Auth", "Login"),
        "renamed \"Auth\" to \"Login\""
    );
}

#[test]
fn only_a_derived_title_takes_the_agents_title() {
    assert!(takes_agent_title(&child(TitleSource::Derived)));
    assert!(!takes_agent_title(&child(TitleSource::Given)));
    assert!(!takes_agent_title(&child(TitleSource::Chosen)));
}

#[test]
fn a_rename_names_a_child_only_when_it_names_another_session() {
    let (caller, other) = (crate::ids::SessionId::new(), crate::ids::SessionId::new());

    assert_eq!(child_renamed(&caller, Some(&other)), Some(&other));
    assert_eq!(child_renamed(&caller, Some(&caller)), None);
    assert_eq!(child_renamed(&caller, None), None);
}
