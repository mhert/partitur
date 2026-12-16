#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::io;
use std::path::PathBuf;

use super::*;
use crate::app::test_support::stored_session;
use crate::archive::Archived;
use crate::ids::ProjectId;
use crate::peers::READ_PAGE_CHARS;
use crate::project::Repository;
use crate::session::Fold;

/// A project with the repositories `names`, the first of them the root when `root` is set.
fn project(names: &[&str], root: bool) -> Project {
    Project {
        id: ProjectId::new(),
        root: PathBuf::from("/work/shop"),
        name: "shop".into(),
        repositories: names
            .iter()
            .enumerate()
            .map(|(at, name)| Repository {
                id: RepositoryId::try_from(*name).unwrap(),
                path: PathBuf::from("/work/shop").join(name),
                name: (*name).into(),
                instruction_files: Vec::new(),
                is_root: root && at == 0,
            })
            .collect(),
        instruction_files: Vec::new(),
        closed: false,
        fold: Fold::Open,
    }
}

fn api() -> RepositoryId {
    RepositoryId::try_from("api").unwrap()
}

/// `sessions` held as the app holds them.
fn holding(sessions: &[Session]) -> Sessions {
    let mut held = Sessions::default();
    for session in sessions {
        held.add(session.clone());
    }
    held
}

/// Records that build a transcript of the user's texts `texts`.
fn records(texts: &[String]) -> Vec<TranscriptRecord> {
    texts
        .iter()
        .map(|text| TranscriptRecord::UserText(text.clone()))
        .collect()
}

#[test]
fn a_session_of_the_callers_project_is_readable() {
    let shop = project(&[], false);
    let target = stored_session(&shop, "Auth", 1);
    let sessions = holding(std::slice::from_ref(&target));

    assert_eq!(
        readable(&sessions, &shop.id, &target.id).map(|session| &session.id),
        Some(&target.id)
    );
}

#[test]
fn a_session_of_another_project_is_not_readable() {
    let shop = project(&[], false);
    let other = project(&[], false);
    let target = stored_session(&other, "Auth", 1);
    let sessions = holding(std::slice::from_ref(&target));

    assert!(readable(&sessions, &shop.id, &target.id).is_none());
}

#[test]
fn an_unknown_session_is_not_readable() {
    let shop = project(&[], false);
    let unknown = stored_session(&shop, "Auth", 1);

    assert!(readable(&holding(&[]), &shop.id, &unknown.id).is_none());
}

#[test]
fn a_deleted_session_is_refused_whatever_its_load_gave() {
    let target = stored_session(&project(&[], false), "Auth", 1);
    let failed = Arc::new(StoreError::Io {
        path: PathBuf::from("/store/auth"),
        source: io::Error::other("disk gone"),
    });

    for loaded in [Ok(records(&["hello".into()])), Err(failed)] {
        assert_eq!(
            read_answer(&target.id, "Auth", None, true, loaded),
            Err(format!("{} is not a session of this project", target.id))
        );
    }
}

#[test]
fn a_read_answers_the_page_asked_for() {
    let target = stored_session(&project(&[], false), "Auth", 1);
    let long = |c: char| c.to_string().repeat(READ_PAGE_CHARS / 2);
    let texts = [long('a'), long('b')];

    let answer = read_answer(&target.id, "Auth", Some(1), false, Ok(records(&texts))).unwrap();

    assert_eq!(
        answer,
        format!(
            "session {} · Auth · page 1 of 2\n\nuser: {}",
            target.id, texts[0]
        )
    );
}

#[test]
fn a_read_without_a_page_answers_the_last_one() {
    let target = stored_session(&project(&[], false), "Auth", 1);
    let long = |c: char| c.to_string().repeat(READ_PAGE_CHARS / 2);
    let texts = [long('a'), long('b')];

    let answer = read_answer(&target.id, "Auth", None, false, Ok(records(&texts))).unwrap();

    assert_eq!(
        answer,
        format!(
            "session {} · Auth · page 2 of 2\n\nuser: {}\n\nearlier: read_session(session_id, page: 1)",
            target.id, texts[1]
        )
    );
}

#[test]
fn a_failed_load_answers_its_text() {
    let target = stored_session(&project(&[], false), "Auth", 1);
    let failed = StoreError::Corrupt {
        path: PathBuf::from("/store/auth"),
        detail: "bad line".into(),
    };
    let text = failed.to_string();

    assert_eq!(
        read_answer(&target.id, "Auth", None, false, Err(Arc::new(failed))),
        Err(text)
    );
}

#[test]
fn a_loaded_transcript_answers_its_page() {
    let target = stored_session(&project(&[], false), "Auth", 1);
    let transcript = Transcript::from_updates(&records(&["hello".into()]));

    assert_eq!(
        page_answer(&target.id, "Auth", &transcript, None),
        Ok(format!(
            "session {} · Auth · page 1 of 1\n\nuser: hello",
            target.id
        ))
    );
}

#[test]
fn a_proposed_session_works_in_the_repository_given() {
    let shop = project(&["api", "web"], false);
    let mut caller = stored_session(&shop, "Auth", 1);
    caller.scope = Scope::Repository(RepositoryId::try_from("web").unwrap());

    assert_eq!(proposed_repository(Some(api()), &caller, &shop), Ok(api()));
}

#[test]
fn a_proposed_session_without_a_repository_works_in_the_callers() {
    let shop = project(&["web", "api"], false);
    let mut caller = stored_session(&shop, "Auth", 1);
    caller.scope = Scope::Repository(api());

    assert_eq!(proposed_repository(None, &caller, &shop), Ok(api()));
}

#[test]
fn a_project_wide_caller_proposes_in_the_first_repository_an_orchestrator_works_on() {
    let shop = project(&["shop", "api", "web"], true);
    let caller = stored_session(&shop, "Auth", 1);

    assert_eq!(proposed_repository(None, &caller, &shop), Ok(api()));
}

#[test]
fn a_project_wide_caller_of_a_project_without_a_repository_is_refused() {
    let shop = project(&[], false);
    let caller = stored_session(&shop, "Auth", 1);

    assert_eq!(
        proposed_repository(None, &caller, &shop),
        Err(NO_REPOSITORY)
    );
}

#[test]
fn the_list_holds_the_project_live_newest_first_then_archived_newest_first() {
    let shop = project(&[], false);
    let caller = stored_session(&shop, "Caller", 2);
    let newest = stored_session(&shop, "Newest", 5);
    let mut old_archived = stored_session(&shop, "Old archived", 1);
    old_archived.archived = Some(Archived { at: 9 });
    let mut archived = stored_session(&shop, "Archived", 4);
    archived.archived = Some(Archived { at: 9 });
    let elsewhere = stored_session(&project(&[], false), "Elsewhere", 3);
    let sessions = holding(&[
        old_archived.clone(),
        caller.clone(),
        elsewhere,
        archived.clone(),
        newest.clone(),
    ]);

    let list = sessions_list(&sessions, &caller, |_| None);

    let lines: Vec<String> = [&newest, &caller, &archived, &old_archived]
        .into_iter()
        .map(|session| session_line(session, &caller.id, None))
        .collect();
    assert_eq!(list, format!("sessions:\n{}", lines.join("\n")));
}

#[test]
fn the_list_names_the_gate_a_session_waits_at_and_the_callers_own_line() {
    let shop = project(&[], false);
    let caller = stored_session(&shop, "Caller", 1);
    let waiting = stored_session(&shop, "Waiting", 2);
    let waiting_id = waiting.id.clone();
    let sessions = holding(&[caller.clone(), waiting]);

    let list = sessions_list(&sessions, &caller, |id| {
        (*id == waiting_id).then_some("design")
    });

    let lines: Vec<&str> = list.lines().collect();
    assert_eq!(lines[0], "sessions:");
    assert!(lines[1].starts_with("- Waiting"), "{list}");
    assert!(lines[1].ends_with(" · waits at its design"), "{list}");
    assert!(lines[2].starts_with("- Caller"), "{list}");
    assert!(lines[2].ends_with(" · this session"), "{list}");
    assert!(!lines[2].contains("waits at"), "{list}");
}
