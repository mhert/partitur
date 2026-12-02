#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::backend::ProposedChild;
use crate::ids::ConfigValueId;

fn checked_out() -> BranchChoice {
    BranchChoice {
        mode: BranchMode::CheckedOut,
        branch: String::new(),
        base: Some("main".into()),
        fetch: true,
        existing: None,
    }
}

#[test]
fn an_old_proposal_reads_without_suggestions() {
    let child: ProposedChild =
        serde_json::from_str(r#"{"repository":"api","prompt":"p","title":"t"}"#).unwrap();

    assert_eq!(child.suggested, Suggested::default());
    let json = serde_json::to_string(&child).unwrap();
    for key in [
        "backend",
        "model",
        "effort",
        "review",
        "folder",
        "branch",
        "branch_name",
    ] {
        assert!(!json.contains(&format!("\"{key}\"")), "{key} in {json}");
    }
}

#[test]
fn suggestions_survive_a_round_trip_beside_the_child() {
    let mut child: ProposedChild =
        serde_json::from_str(r#"{"repository":"api","prompt":"p","title":"t"}"#).unwrap();
    child.suggested.model = Some("opus".into());
    child.suggested.folder = Some(Folder::Worktree);

    let json = serde_json::to_string(&child).unwrap();

    assert!(json.contains(r#""model":"opus""#), "{json}");
    assert!(json.contains(r#""folder":"worktree""#), "{json}");
    assert_eq!(serde_json::from_str::<ProposedChild>(&json).unwrap(), child);
}

#[test]
fn suggested_branch_applies_folder_kind_and_name() {
    let new_in_worktree = suggested_branch(
        checked_out(),
        &Suggested {
            folder: Some(Folder::Worktree),
            branch: Some(BranchKind::New),
            branch_name: Some("fix-x".into()),
            ..Suggested::default()
        },
    );
    assert_eq!(new_in_worktree.mode, BranchMode::Worktree);
    assert_eq!(new_in_worktree.branch, "fix-x");
    assert_eq!(new_in_worktree.base.as_deref(), Some("main"));
    assert!(new_in_worktree.fetch);

    let existing = suggested_branch(
        checked_out(),
        &Suggested {
            branch: Some(BranchKind::Existing),
            branch_name: Some("dev".into()),
            ..Suggested::default()
        },
    );
    assert_eq!(existing.mode, BranchMode::ExistingBranch);
    assert_eq!(existing.existing.as_deref(), Some("dev"));
    assert_eq!(existing.branch, "");

    let as_is_in_worktree = suggested_branch(
        checked_out(),
        &Suggested {
            folder: Some(Folder::Worktree),
            branch: Some(BranchKind::AsIs),
            ..Suggested::default()
        },
    );
    assert_eq!(as_is_in_worktree, checked_out());

    let only_folder = suggested_branch(
        checked_out(),
        &Suggested {
            folder: Some(Folder::Worktree),
            ..Suggested::default()
        },
    );
    assert_eq!(only_folder.mode, BranchMode::Worktree);
}

#[test]
fn suggested_branch_without_suggestions_changes_nothing() {
    assert_eq!(
        suggested_branch(checked_out(), &Suggested::default()),
        checked_out()
    );
}

#[test]
fn find_choice_matches_id_or_name_ignoring_case() {
    let choices =
        [("claude-opus-5-5", "Opus"), ("sonnet", "Sonnet")].map(|(id, name)| ConfigChoice {
            id: ConfigValueId::new(id),
            name: name.into(),
        });

    assert_eq!(find_choice(&choices, "OPUS"), choices.first());
    assert_eq!(find_choice(&choices, "Sonnet"), choices.get(1));
    assert_eq!(find_choice(&choices, "CLAUDE-opus-5-5"), choices.first());
    assert_eq!(find_choice(&choices, "haiku"), None);
}
