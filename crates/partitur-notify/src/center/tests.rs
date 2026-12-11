#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::channel::mpsc::{TryRecvError, UnboundedReceiver};
use partitur_core::{Notice, NoticeKey, Notifier, NotifierEvent, SessionId};

use super::{Center, CenterNotifier, Reports};

/// What a fake centre was asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Call {
    Post(String, String, String),
    Remove(String),
}

/// A centre that records its calls, and refuses to post a notification titled `refuse`.
#[derive(Clone, Default)]
struct FakeCenter {
    calls: Arc<Mutex<Vec<Call>>>,
    /// Where the worker handed over the reports, for a test to click through.
    reports: Arc<Mutex<Option<Reports>>>,
}

impl FakeCenter {
    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    /// The reports of the worker, waited for: the worker connects on its own thread.
    fn reports(&self) -> Reports {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(reports) = self.reports.lock().unwrap().clone() {
                return reports;
            }
            assert!(Instant::now() < deadline, "the worker never connected");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

impl Center for FakeCenter {
    fn post(&mut self, identifier: &str, title: &str, body: &str) -> Result<(), String> {
        if title == "refuse" {
            return Err("the centre refused".to_owned());
        }
        self.calls.lock().unwrap().push(Call::Post(
            identifier.to_owned(),
            title.to_owned(),
            body.to_owned(),
        ));
        Ok(())
    }

    fn remove(&mut self, identifier: &str) {
        self.calls
            .lock()
            .unwrap()
            .push(Call::Remove(identifier.to_owned()));
    }
}

/// A notifier over a fresh fake centre.
fn started() -> (CenterNotifier, FakeCenter, UnboundedReceiver<NotifierEvent>) {
    let center = FakeCenter::default();
    let (notifier, events) = CenterNotifier::start("notify-test", {
        let center = center.clone();
        move |reports| {
            *center.reports.lock().unwrap() = Some(reports);
            Ok(center)
        }
    });
    (notifier, center, events)
}

fn notice(key: &NoticeKey, summary: &str) -> Notice {
    Notice {
        key: key.clone(),
        summary: summary.to_owned(),
        body: "Waiting for you".to_owned(),
    }
}

fn session() -> NoticeKey {
    NoticeKey::Session(SessionId::new())
}

/// Waits until the centre got `count` calls and returns them: the worker runs on its thread.
fn calls(center: &FakeCenter, count: usize) -> Vec<Call> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let calls = center.calls();
        if calls.len() >= count {
            return calls;
        }
        assert!(Instant::now() < deadline, "only {calls:?} arrived");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The next event, waited for.
fn next(events: &mut UnboundedReceiver<NotifierEvent>) -> NotifierEvent {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match events.try_recv() {
            Ok(event) => return event,
            Err(TryRecvError::Closed) => panic!("the notifier is gone"),
            Err(TryRecvError::Empty) => {
                assert!(Instant::now() < deadline, "no event arrived");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

/// Lets the worker finish what is queued, by a command whose effect can be waited for.
fn settle(notifier: &mut CenterNotifier, center: &FakeCenter) {
    let marker = session();
    let before = center.calls().len();
    notifier.show(notice(&marker, "marker"));
    calls(center, before + 1);
}

#[test]
fn a_notice_is_posted_under_its_keys_tag() {
    let (mut notifier, center, _events) = started();
    let key = session();

    notifier.show(notice(&key, "Fix login"));

    assert_eq!(
        calls(&center, 1),
        [Call::Post(
            key.tag(),
            "Fix login".to_owned(),
            "Waiting for you".to_owned()
        )]
    );
}

#[test]
fn a_newer_notice_of_a_key_takes_the_identifier_of_the_older() {
    let (mut notifier, center, _events) = started();
    let key = session();

    notifier.show(notice(&key, "first"));
    notifier.show(notice(&key, "second"));
    notifier.show(notice(&NoticeKey::Update, "update"));

    let identifiers: Vec<String> = calls(&center, 3)
        .into_iter()
        .map(|call| match call {
            Call::Post(identifier, ..) | Call::Remove(identifier) => identifier,
        })
        .collect();
    assert_eq!(identifiers, [key.tag(), key.tag(), "update".to_owned()]);
}

#[test]
fn withdrawing_a_shown_key_removes_its_notification() {
    let (mut notifier, center, _events) = started();
    let key = session();
    notifier.show(notice(&key, "Fix login"));

    notifier.withdraw(&key);
    // Withdrawn already: nothing is removed twice.
    notifier.withdraw(&key);
    settle(&mut notifier, &center);

    let calls = center.calls();
    assert_eq!(calls.get(1), Some(&Call::Remove(key.tag())));
    assert_eq!(
        calls
            .iter()
            .filter(|call| matches!(call, Call::Remove(_)))
            .count(),
        1
    );
}

#[test]
fn withdrawing_a_key_never_shown_removes_nothing() {
    let (mut notifier, center, _events) = started();

    notifier.withdraw(&session());
    settle(&mut notifier, &center);

    assert!(
        center
            .calls()
            .iter()
            .all(|call| matches!(call, Call::Post(..)))
    );
}

#[test]
fn a_click_on_a_shown_notification_is_reported_with_its_key() {
    let (mut notifier, center, mut events) = started();
    let key = session();
    notifier.show(notice(&key, "Fix login"));
    calls(&center, 1);

    center.reports().clicked(&key.tag());

    assert_eq!(
        next(&mut events),
        NotifierEvent::Clicked { key, token: None }
    );
}

#[test]
fn a_click_after_the_withdrawal_or_on_another_identifier_is_ignored() {
    let (mut notifier, center, mut events) = started();
    let key = session();
    notifier.show(notice(&key, "Fix login"));
    notifier.withdraw(&key);
    calls(&center, 2);

    let reports = center.reports();
    reports.clicked(&key.tag());
    reports.clicked("not a tag");
    reports.clicked(&session().tag());

    assert!(matches!(events.try_recv(), Err(TryRecvError::Empty)));
}

#[test]
fn a_notification_the_centre_refuses_is_reported_and_not_shown() {
    let (mut notifier, center, mut events) = started();
    let key = session();

    notifier.show(notice(&key, "refuse"));

    assert_eq!(
        next(&mut events),
        NotifierEvent::Failed("the centre refused".to_owned())
    );
    center.reports().clicked(&key.tag());
    notifier.withdraw(&key);
    settle(&mut notifier, &center);
    assert!(matches!(events.try_recv(), Err(TryRecvError::Empty)));
    assert!(
        center
            .calls()
            .iter()
            .all(|call| matches!(call, Call::Post(..)))
    );
}

#[test]
fn a_notification_the_centre_fails_later_is_reported_and_forgotten() {
    let (mut notifier, center, mut events) = started();
    let key = session();
    notifier.show(notice(&key, "Fix login"));
    calls(&center, 1);
    let reports = center.reports();

    reports.failed(&key.tag(), "not allowed");

    assert_eq!(
        next(&mut events),
        NotifierEvent::Failed("not allowed".to_owned())
    );
    reports.clicked(&key.tag());
    assert!(matches!(events.try_recv(), Err(TryRecvError::Empty)));
}

#[test]
fn a_refusal_of_all_notifications_is_reported_and_keeps_the_keys_shown() {
    let (mut notifier, center, mut events) = started();
    let key = session();
    notifier.show(notice(&key, "Fix login"));
    calls(&center, 1);
    let reports = center.reports();

    reports.refused("not allowed");

    assert_eq!(
        next(&mut events),
        NotifierEvent::Failed("not allowed".to_owned())
    );
    // The user may allow notifications later, and the notice is then there to be withdrawn.
    notifier.withdraw(&key);
    assert_eq!(calls(&center, 2).get(1), Some(&Call::Remove(key.tag())));
}

#[test]
fn a_centre_that_cannot_be_reached_is_reported_by_every_notice() {
    let (mut notifier, mut events) = CenterNotifier::start("notify-test", |_reports| {
        Err::<FakeCenter, _>("no bundle".to_owned())
    });

    notifier.show(notice(&session(), "one"));
    notifier.show(notice(&session(), "two"));
    notifier.withdraw(&session());

    assert_eq!(next(&mut events), NotifierEvent::Failed("no bundle".into()));
    assert_eq!(next(&mut events), NotifierEvent::Failed("no bundle".into()));
}

#[test]
fn one_thread_serves_every_notice_and_ends_with_the_notifier() {
    let threads = Arc::new(Mutex::new(Vec::new()));
    let center = FakeCenter::default();
    let (mut notifier, mut events) = CenterNotifier::start("notify-test", {
        let (center, threads) = (center.clone(), Arc::clone(&threads));
        move |_reports| {
            threads.lock().unwrap().push(std::thread::current().id());
            Ok(center)
        }
    });
    for n in 0..20 {
        notifier.show(notice(&session(), &format!("notice {n}")));
    }
    calls(&center, 20);
    assert_eq!(threads.lock().unwrap().len(), 1);

    drop(notifier);

    // The worker ends, and with it the last sender of the events.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !matches!(events.try_recv(), Err(TryRecvError::Closed)) {
        assert!(Instant::now() < deadline, "the worker did not end");
        std::thread::sleep(Duration::from_millis(1));
    }
}
