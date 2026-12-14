#![allow(clippy::unwrap_used)]

use super::*;

/// A reading for the Env tab's Git card of a session in `web`.
fn web_reading() -> Work {
    Work::EnvCheck {
        session: SessionId::new(),
        folder: PathBuf::from("/p/web"),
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
    let reading = Work::EnvCheck {
        session: SessionId::new(),
        folder: PathBuf::from("/p/api"),
    };
    let other = web_reading();
    work.record(GitRequestId(1), reading.clone());
    work.record(GitRequestId(2), other.clone());

    assert_eq!(work.take(GitRequestId(2)), Some(other));
    assert_eq!(work.take(GitRequestId(2)), None);
    assert_eq!(work.take(GitRequestId(1)), Some(reading));
}

#[test]
fn the_readings_for_a_session_are_found() {
    let mut work = GitWork::default();
    let (shown, also, other) = (SessionId::new(), SessionId::new(), SessionId::new());
    work.record(
        GitRequestId(101),
        Work::EnvCheck {
            session: shown.clone(),
            folder: PathBuf::from("/p/api"),
        },
    );
    work.record(
        GitRequestId(102),
        Work::EnvCheck {
            session: also.clone(),
            folder: PathBuf::from("/p/web"),
        },
    );
    work.record(GitRequestId(103), web_reading());

    assert!(work.reads_for(&shown));
    assert!(work.reads_for(&also));
    assert!(!work.reads_for(&other));
}
