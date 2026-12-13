#![allow(clippy::unwrap_used)]

use super::*;

/// An undo restoring the repository `api`.
fn undo() -> Work {
    Work::Undo {
        repositories: vec!["api".into()],
    }
}

#[test]
fn a_request_nothing_waits_for_takes_nothing() {
    let mut work = GitWork::default();

    assert_eq!(work.take(GitRequestId(7)), None);
}

#[test]
fn a_recorded_request_hands_its_work_back_once() {
    let mut work = GitWork::default();
    let reading = Work::CleanupCheck {
        session: SessionId::new(),
    };
    work.record(GitRequestId(1), reading.clone());
    work.record(GitRequestId(2), undo());

    assert_eq!(work.take(GitRequestId(2)), Some(undo()));
    assert_eq!(work.take(GitRequestId(2)), None);
    assert_eq!(work.take(GitRequestId(1)), Some(reading));
}

#[test]
fn the_readings_for_a_session_are_found() {
    let mut work = GitWork::default();
    let (shown, deleted, other) = (SessionId::new(), SessionId::new(), SessionId::new());
    work.record(
        GitRequestId(101),
        Work::EnvCheck {
            session: shown.clone(),
            folder: PathBuf::from("/p/api"),
        },
    );
    work.record(
        GitRequestId(102),
        Work::CleanupCheck {
            session: deleted.clone(),
        },
    );

    assert!(work.reads_for(&shown));
    assert!(work.reads_for(&deleted));
    assert!(!work.reads_for(&other));
}
