use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::*;
use crate::files::ResolvedPath;

/// The answers of a resolve that found `path`.
fn found(path: &Path) -> Vec<Result<FilesAnswer, FilesError>> {
    vec![Ok(FilesAnswer::Resolved(vec![ResolvedPath {
        given: path.to_path_buf(),
        canonical: Some(path.to_path_buf()),
        is_symlink: false,
        present: true,
    }]))]
}

/// The answers of a resolve that found nothing at `path`.
fn missing(path: &Path) -> Vec<Result<FilesAnswer, FilesError>> {
    vec![Ok(FilesAnswer::Resolved(vec![ResolvedPath {
        given: path.to_path_buf(),
        canonical: None,
        is_symlink: false,
        present: false,
    }]))]
}

#[test]
fn a_folder_is_asked_about_once_at_a_time() {
    let mut folders = Folders::default();
    let mut ids = Ids::new();
    let path = Path::new("/wt/feat-x");
    folders.show(Owner::Draft, vec![path.to_path_buf()]);

    let ask = folders.ask(path, true, &mut ids);
    assert_eq!(
        ask,
        Some(FilesAsk {
            request: FilesRequestId(1),
            queries: vec![FilesQuery::Resolve(vec![path.to_path_buf()])],
        })
    );
    assert_eq!(
        ids.files_owner(FilesRequestId(1)),
        Some(FilesOwner::Folders)
    );
    assert_eq!(folders.ask(path, true, &mut ids), None);

    assert!(folders.answered(FilesRequestId(1), &found(path)));
    assert_eq!(folders.ask(path, false, &mut ids), None);
    let again = folders.ask(path, true, &mut ids);
    assert_eq!(again.map(|ask| ask.request), Some(FilesRequestId(2)));
}

#[test]
fn asking_now_asks_even_while_an_answer_is_on_its_way() {
    let mut folders = Folders::default();
    let mut ids = Ids::new();
    let path = Path::new("/wt/feat-x");

    let first = folders.ask(path, true, &mut ids).map(|ask| ask.request);
    let now = folders.ask_now(path, &mut ids);

    assert_eq!(first, Some(FilesRequestId(1)));
    assert_eq!(
        now,
        FilesAsk {
            request: FilesRequestId(2),
            queries: vec![FilesQuery::Resolve(vec![path.to_path_buf()])],
        }
    );
    assert_eq!(
        ids.files_owner(FilesRequestId(2)),
        Some(FilesOwner::Folders)
    );
}

#[test]
fn an_answer_says_whether_the_folder_exists() {
    let mut folders = Folders::default();
    let mut ids = Ids::new();
    let (made, gone) = (Path::new("/wt/made"), Path::new("/wt/gone"));
    folders.show(Owner::Draft, vec![made.to_path_buf(), gone.to_path_buf()]);
    let asked_made = folders.ask_now(made, &mut ids).request;
    let asked_gone = folders.ask_now(gone, &mut ids).request;

    assert!(folders.answered(asked_made, &found(made)));
    let refused = vec![Err(FilesError::Unavailable("gone".into()))];
    assert!(folders.answered(asked_gone, &refused));

    assert!(folders.exists(made));
    assert!(!folders.exists(gone));
    assert!(!folders.answered(FilesRequestId(99), &found(gone)));
    assert!(!folders.exists(gone));
}

#[test]
fn an_older_answer_arriving_last_does_not_undo_a_newer_one() {
    let mut folders = Folders::default();
    let mut ids = Ids::new();
    let path = Path::new("/wt/feat-x");
    folders.show(Owner::Draft, vec![path.to_path_buf()]);
    let older = folders.ask_now(path, &mut ids).request;
    let newer = folders.ask_now(path, &mut ids).request;

    assert!(folders.answered(newer, &found(path)));
    assert!(folders.answered(older, &missing(path)));

    assert!(folders.exists(path));
}

#[test]
fn answers_about_folders_nothing_shows_are_forgotten() {
    let mut folders = Folders::default();
    let mut ids = Ids::new();
    let (shown, unshown) = (PathBuf::from("/wt/shown"), PathBuf::from("/wt/unshown"));
    folders.show(Owner::Draft, vec![shown.clone()]);
    let asked_shown = folders.ask_now(&shown, &mut ids).request;
    let asked_unshown = folders.ask_now(&unshown, &mut ids).request;
    assert!(folders.answered(asked_shown, &found(&shown)));
    assert!(folders.answered(asked_unshown, &found(&unshown)));
    // Taking an answer in forgets nothing by itself.
    assert!(folders.known.contains_key(&unshown));

    folders.forget_unshown();
    assert!(folders.known.contains_key(&shown));
    assert!(!folders.known.contains_key(&unshown));

    folders.hide(&Owner::Draft);
    assert!(folders.known.is_empty());
}

#[test]
fn the_proposals_that_show_folders_are_listed() {
    let mut folders = Folders::default();
    let (first, second) = (ProposalId::new(), ProposalId::new());
    folders.show(Owner::Draft, vec![PathBuf::from("/wt/draft")]);
    folders.show(
        Owner::Proposal(first.clone()),
        vec![PathBuf::from("/wt/first")],
    );
    folders.show(
        Owner::Proposal(second.clone()),
        vec![PathBuf::from("/wt/second")],
    );

    let listed: HashSet<&ProposalId> = folders.proposals().collect();
    assert_eq!(listed, HashSet::from([&first, &second]));

    folders.hide(&Owner::Proposal(first));
    let listed: Vec<&ProposalId> = folders.proposals().collect();
    assert_eq!(listed, [&second]);
}
