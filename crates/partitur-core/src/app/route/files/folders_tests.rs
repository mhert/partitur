#![allow(
    clippy::disallowed_methods,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::app::folders::Owner;
use crate::app::test_support::{answer_files, fixture};
use crate::files::{FilesAnswer, FilesError, FilesEvent, FilesQuery, FilesRequestId, ResolvedPath};
use crate::machine_path::MachinePath;
use crate::testing::at;

fn resolves(files: &crate::testing::MemoryFiles) -> Vec<MachinePath> {
    files
        .queries()
        .into_iter()
        .filter_map(|query| match query {
            FilesQuery::Resolve(mut paths) if paths.len() == 1 => paths.pop(),
            _ => None,
        })
        .collect()
}

#[test]
fn a_folder_is_asked_about_once_at_a_time_and_again_only_when_wanted() {
    let mut fixture = fixture();
    let dir = tempfile::tempdir().unwrap();
    let folder = at(dir.path().join("wt"));
    let never = at(dir.path().join("never"));
    fixture
        .app
        .folders
        .show(Owner::Draft, vec![folder.clone(), never.clone()]);

    fixture.app.ask_folder(&folder, true);
    fixture.app.ask_folder(&folder, true);
    assert_eq!(resolves(&fixture.files), std::slice::from_ref(&folder));
    assert!(!fixture.app.folders.exists(&folder));

    std::fs::create_dir(folder.as_path()).unwrap();
    answer_files(&mut fixture);
    assert!(fixture.app.folders.exists(&folder));

    fixture.app.ask_folder(&folder, false);
    assert_eq!(resolves(&fixture.files).len(), 1);
    fixture.app.ask_folder(&folder, true);
    assert_eq!(resolves(&fixture.files).len(), 2);
    std::fs::remove_dir(folder.as_path()).unwrap();
    answer_files(&mut fixture);
    assert!(!fixture.app.folders.exists(&folder));

    fixture.app.ask_folder(&never, false);
    assert_eq!(resolves(&fixture.files).last(), Some(&never));
    answer_files(&mut fixture);
}

#[test]
fn a_folder_the_port_could_not_tell_about_counts_as_missing() {
    let mut fixture = fixture();
    let folder = &at("/wt/feat-x");
    fixture.app.folders.show(Owner::Draft, vec![folder.clone()]);
    let request = |fixture: &mut crate::app::test_support::Fixture| {
        fixture.app.ask_folder(folder, true);
        let FilesEvent::Answered { request, .. } = fixture.files.answer().pop().unwrap();
        request
    };

    for answers in [
        vec![Err(FilesError::Unavailable("gone".into()))],
        vec![Ok(FilesAnswer::Read(None))],
        vec![Ok(FilesAnswer::Resolved(vec![ResolvedPath {
            given: at("/elsewhere"),
            canonical: Some(at("/elsewhere")),
            is_symlink: false,
            present: true,
        }]))],
        Vec::new(),
    ] {
        let request = request(&mut fixture);
        let event = FilesEvent::Answered { request, answers };
        assert_eq!(fixture.app.apply_files_event(event).unwrap(), None);
        assert!(!fixture.app.folders.exists(folder));
    }

    let request = request(&mut fixture);
    let found = vec![Ok(FilesAnswer::Resolved(vec![ResolvedPath {
        given: folder.clone(),
        canonical: Some(folder.clone()),
        is_symlink: false,
        present: true,
    }]))];
    let event = FilesEvent::Answered {
        request,
        answers: found.clone(),
    };
    fixture.app.apply_files_event(event).unwrap();
    assert!(fixture.app.folders.exists(folder));

    // An answer no question waits for changes nothing.
    fixture.app.folder_answered(FilesRequestId(999), &found);
    assert!(fixture.app.folders.exists(folder));
}

#[test]
fn only_the_answers_about_folders_still_shown_are_kept() {
    let mut fixture = fixture();
    let dir = tempfile::tempdir().unwrap();
    let (first, second) = (dir.path().join("first"), dir.path().join("second"));
    std::fs::create_dir(&first).unwrap();
    let proposal = crate::ids::ProposalId::new();
    fixture
        .app
        .folders
        .show(Owner::Proposal(proposal.clone()), vec![at(first.clone())]);
    fixture.app.ask_folder(&at(&first), true);
    answer_files(&mut fixture);
    assert!(fixture.app.folders.exists(&at(&first)));

    // Another owner showing another folder keeps the first.
    fixture
        .app
        .folders
        .show(Owner::Draft, vec![at(second.clone())]);
    assert!(fixture.app.folders.exists(&at(&first)));
    // An answer about a folder nothing shows is not kept.
    fixture.app.folders.show(Owner::Draft, Vec::new());
    fixture.app.ask_folder(&at(&second), true);
    std::fs::create_dir(&second).unwrap();
    answer_files(&mut fixture);
    fixture
        .app
        .folders
        .show(Owner::Draft, vec![at(second.clone())]);
    assert!(!fixture.app.folders.exists(&at(&second)));

    fixture.app.folders.hide(&Owner::Proposal(proposal.clone()));
    fixture
        .app
        .folders
        .show(Owner::Proposal(proposal), vec![at(first.clone())]);
    assert!(!fixture.app.folders.exists(&at(&first)));
}

#[test]
fn an_older_answer_arriving_last_does_not_undo_a_newer_one() {
    let mut fixture = fixture();
    let dir = tempfile::tempdir().unwrap();
    let folder = at(dir.path().join("wt"));
    fixture.app.folders.show(Owner::Draft, vec![folder.clone()]);
    fixture.app.ask_folder(&folder, true);
    let older = fixture.files.answer();
    std::fs::create_dir(folder.as_path()).unwrap();
    fixture.app.ask_folder_now(&folder);
    let newer = fixture.files.answer();

    for event in newer.into_iter().chain(older) {
        assert_eq!(fixture.app.apply_files_event(event).unwrap(), None);
    }

    assert!(fixture.app.folders.exists(&folder));
}
