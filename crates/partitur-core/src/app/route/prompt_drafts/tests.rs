#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::app::test_support::{project_dir, store_with, stored_session};
use crate::app::{App, AppError};
use crate::ids::SessionId;
use crate::prompt_draft::PromptDraft;
use crate::settings::GlobalSettings;
use crate::store::Store as _;
use crate::testing::at;
use crate::testing::{
    FixedClock, MemoryFiles, MemoryGit, MemoryStore, RecordingBackend, discovered, single_claude,
};

fn draft(text: &str) -> PromptDraft {
    PromptDraft {
        text: text.into(),
        attachments: vec!["/tmp/a.png".into()],
    }
}

/// A store holding one project with one session, and that session's id.
fn one_session() -> (MemoryStore, SessionId) {
    let dir = project_dir(&[]);
    let project = discovered(&at(dir.path()));
    let session = stored_session(&project, "s", 1);
    let id = session.id.clone();
    (store_with(&project, &[session]), id)
}

/// An app loaded over `store`, owned by the test so it can be dropped.
fn load(store: &MemoryStore) -> App {
    let (backends, default) = single_claude();
    App::load(
        Box::new(RecordingBackend::new()),
        Box::new(store.clone()),
        Box::new(store.clone()),
        Box::new(MemoryGit::new()),
        Box::new(MemoryFiles::on_disk().with_settings_from(store.clone())),
        backends,
        default,
        GlobalSettings::default(),
        Box::new(FixedClock::default()),
    )
    .unwrap()
}

#[test]
fn drafts_saved_before_load_are_there_after_it() {
    let (store, id) = one_session();
    let project = store.project_of(&id).unwrap();
    store
        .save_prompt_draft(project, id.clone(), &draft("hi"))
        .unwrap();

    let app = load(&store);

    assert_eq!(app.prompt_draft(&id), Some(&draft("hi")));
    assert_eq!(app.prompt_draft(&SessionId::new()), None);
}

#[test]
fn an_unreadable_draft_loads_as_none() {
    let (store, id) = one_session();
    let project = store.project_of(&id).unwrap();
    store
        .save_prompt_draft(project, id.clone(), &draft("hi"))
        .unwrap();
    store.fail_draft_load(id.clone());

    let app = load(&store);

    assert_eq!(app.prompt_draft(&id), None);
}

#[test]
fn setting_a_draft_queues_nothing_until_saved() {
    let (store, id) = one_session();
    let mut app = load(&store);

    app.set_prompt_draft(&id, draft("hi")).unwrap();
    assert_eq!(app.prompt_draft(&id), Some(&draft("hi")));
    assert_eq!(store.prompt_draft(&id), None);
    assert_eq!(store.draft_saves(), 0);

    app.save_prompt_drafts();
    assert_eq!(store.prompt_draft(&id), Some(draft("hi")));
    assert_eq!(store.draft_saves(), 1);

    app.save_prompt_drafts();
    drop(app);
    assert_eq!(store.draft_saves(), 1);
}

#[test]
fn an_emptied_draft_removes_the_saved_one() {
    let (store, id) = one_session();
    let mut app = load(&store);
    app.set_prompt_draft(&id, draft("hi")).unwrap();
    app.save_prompt_drafts();

    app.set_prompt_draft(&id, PromptDraft::default()).unwrap();
    app.save_prompt_drafts();

    assert_eq!(store.prompt_draft(&id), None);
    assert_eq!(app.prompt_draft(&id), None);
}

#[test]
fn dropping_the_app_saves_unsaved_drafts() {
    let (store, id) = one_session();
    let mut app = load(&store);
    app.set_prompt_draft(&id, draft("hi")).unwrap();

    drop(app);

    assert_eq!(store.prompt_draft(&id), Some(draft("hi")));
}

#[test]
fn a_deleted_session_takes_its_draft_along() {
    let (store, id) = one_session();
    let mut app = load(&store);
    app.set_prompt_draft(&id, draft("hi")).unwrap();

    app.delete(id.clone(), &[]).unwrap();

    assert_eq!(app.prompt_draft(&id), None);
    assert!(!app.holds_anything_for(&id));
    assert!(matches!(
        app.set_prompt_draft(&id, draft("late")),
        Err(AppError::UnknownSession(unknown)) if unknown == id
    ));
    drop(app);
    assert_eq!(store.prompt_draft(&id), None);
    assert_eq!(store.draft_saves(), 0);
}
