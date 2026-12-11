#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use semver::Version;

use crate::app::AppError;
use crate::app::test_support::{Fixture, fixture, fixture_global, fixture_on, fixture_with};
use crate::link_opener::LinkOpener;
use crate::notifier::{Notice, NoticeKey};
use crate::settings::{GlobalSettings, Level, SettingsLayer};
use crate::testing::{
    MemoryStore, NotifierCall, RecordingNotifier, RecordingUpdates, apply_store, single_claude,
};
use crate::updates::{NoUpdates, Release, UpdateNotice, UpdatesEvent};

use crate::app::updates::{CHECK_EVERY, FIRST_CHECK_AFTER, RETRY_AFTER};

fn version(text: &str) -> Version {
    Version::parse(text).unwrap()
}

fn release(text: &str) -> Release {
    Release {
        version: version(text),
        url: format!("https://github.com/mhert/partitur/releases/tag/v{text}"),
    }
}

fn latest(text: &str) -> UpdatesEvent {
    UpdatesEvent::Latest(release(text))
}

fn started(fixture: &mut Fixture, running: &str) -> RecordingUpdates {
    let updates = RecordingUpdates::new();
    fixture
        .app
        .set_updates(Box::new(updates.clone()), version(running));
    updates
}

fn watched(fixture: &mut Fixture) -> RecordingNotifier {
    let notifier = RecordingNotifier::new();
    fixture.app.set_notifier(Box::new(notifier.clone()));
    fixture.app.set_window_focused(false);
    notifier
}

fn notice_of(text: &str) -> Notice {
    Notice {
        key: NoticeKey::Update,
        summary: format!("Partitur {text} is available"),
        body: "Click to open the release page.".into(),
    }
}

/// Starts the first check and returns the recording port.
fn after_first_check(fixture: &mut Fixture) -> RecordingUpdates {
    let updates = started(fixture, "0.6.0");
    fixture.clock.advance(FIRST_CHECK_AFTER);
    fixture.app.tick();
    assert_eq!(updates.checks(), 1);
    updates
}

#[test]
fn the_schedule_constants() {
    assert_eq!(FIRST_CHECK_AFTER, 60);
    assert_eq!(CHECK_EVERY, 86_400);
    assert_eq!(RETRY_AFTER, 3_600);
}

#[test]
fn without_set_updates_nothing_is_checked_or_shown() {
    let mut fixture = fixture();
    fixture.clock.advance(100_000);
    fixture.app.tick();
    fixture.app.apply_updates_event(latest("9.0.0"));
    assert_eq!(fixture.app.update_notice(), None);
}

#[test]
fn a_port_that_never_answers_leaves_the_check_in_flight_and_still_takes_an_answer() {
    let mut fixture = fixture();
    fixture
        .app
        .set_updates(Box::new(NoUpdates), version("0.6.0"));
    fixture.clock.advance(FIRST_CHECK_AFTER + 2 * CHECK_EVERY);
    fixture.app.tick();
    assert_eq!(fixture.app.update_notice(), None);

    fixture.app.apply_updates_event(latest("0.7.0"));

    assert_eq!(
        fixture.app.update_notice().map(|notice| notice.version),
        Some(version("0.7.0"))
    );
}

#[test]
fn the_first_check_runs_a_minute_after_start() {
    let mut fixture = fixture();
    let updates = started(&mut fixture, "0.6.0");
    fixture.clock.advance(59);
    fixture.app.tick();
    assert_eq!(updates.checks(), 0);
    fixture.clock.advance(1);
    fixture.app.tick();
    assert_eq!(updates.checks(), 1);
}

#[test]
fn only_one_check_is_in_flight() {
    let mut fixture = fixture();
    let updates = after_first_check(&mut fixture);
    fixture.clock.advance(200_000);
    fixture.app.tick();
    fixture.app.tick();
    assert_eq!(updates.checks(), 1);
}

#[test]
fn the_next_check_is_due_a_day_after_an_answer_and_an_hour_after_a_failure() {
    for (answer, wait) in [
        (latest("0.6.0"), CHECK_EVERY),
        (UpdatesEvent::Failed("x".into()), RETRY_AFTER),
    ] {
        let mut fixture = fixture();
        let updates = after_first_check(&mut fixture);
        fixture.clock.advance(5_000);
        fixture.app.apply_updates_event(answer);
        fixture.clock.advance(wait - 1);
        fixture.app.tick();
        assert_eq!(updates.checks(), 1);
        fixture.clock.advance(1);
        fixture.app.tick();
        assert_eq!(updates.checks(), 2);
    }
}

#[test]
fn an_overdue_check_starts_once() {
    let mut fixture = fixture();
    let updates = after_first_check(&mut fixture);
    fixture.app.apply_updates_event(latest("0.6.0"));
    fixture.clock.advance(300_000);
    fixture.app.tick();
    fixture.app.tick();
    fixture.app.tick();
    assert_eq!(updates.checks(), 2);
}

#[test]
fn an_answer_while_off_does_not_start_a_check_later() {
    let mut fixture = fixture();
    fixture
        .app
        .apply_updates_event(UpdatesEvent::Failed("x".into()));
    let updates = started(&mut fixture, "0.6.0");
    fixture.clock.advance(FIRST_CHECK_AFTER);
    fixture.app.tick();
    assert_eq!(updates.checks(), 1);
}

#[test]
fn a_newer_release_shows_the_notice() {
    let mut fixture = fixture();
    started(&mut fixture, "0.6.0");
    fixture.app.apply_updates_event(latest("0.7.0"));
    assert_eq!(
        fixture.app.update_notice(),
        Some(UpdateNotice {
            version: version("0.7.0"),
            url: "https://github.com/mhert/partitur/releases/tag/v0.7.0".into(),
        })
    );
}

#[test]
fn an_equal_or_older_release_shows_nothing() {
    for text in ["0.6.0", "0.5.9"] {
        let mut fixture = fixture();
        started(&mut fixture, "0.6.0");
        fixture.app.apply_updates_event(latest(text));
        assert_eq!(fixture.app.update_notice(), None, "{text}");
    }
}

#[test]
fn a_pre_release_does_not_count() {
    let mut fixture = fixture();
    started(&mut fixture, "0.6.0");
    fixture.app.apply_updates_event(latest("0.7.0-rc.1"));
    assert_eq!(fixture.app.update_notice(), None);
}

#[test]
fn an_answer_that_does_not_count_keeps_the_notice() {
    let mut fixture = fixture();
    started(&mut fixture, "0.6.0");
    fixture.app.apply_updates_event(latest("0.7.0"));
    fixture.app.apply_updates_event(latest("0.6.0"));
    fixture.app.apply_updates_event(latest("0.8.0-rc.1"));
    fixture
        .app
        .apply_updates_event(UpdatesEvent::Failed("x".into()));
    assert_eq!(
        fixture.app.update_notice().unwrap().version,
        version("0.7.0")
    );
}

#[test]
fn a_newer_release_notifies_once() {
    let mut fixture = fixture();
    let notifier = watched(&mut fixture);
    started(&mut fixture, "0.6.0");
    fixture.app.apply_updates_event(latest("0.7.0"));
    assert_eq!(
        notifier.calls(),
        vec![NotifierCall::Show(notice_of("0.7.0"))]
    );
    fixture.app.apply_updates_event(latest("0.7.0"));
    assert_eq!(notifier.calls().len(), 1);
    fixture.app.apply_updates_event(latest("0.8.0"));
    assert_eq!(
        notifier.calls(),
        vec![
            NotifierCall::Show(notice_of("0.7.0")),
            NotifierCall::Show(notice_of("0.8.0")),
        ]
    );
}

#[test]
fn nothing_pops_up_while_focused_and_the_version_counts_as_announced() {
    let mut fixture = fixture();
    let notifier = watched(&mut fixture);
    started(&mut fixture, "0.6.0");
    fixture.app.set_window_focused(true);
    fixture.app.apply_updates_event(latest("0.7.0"));
    assert_eq!(notifier.calls(), vec![]);
    fixture.app.set_window_focused(false);
    fixture.app.apply_updates_event(latest("0.7.0"));
    assert_eq!(notifier.calls(), vec![]);
}

#[test]
fn an_older_answer_after_a_newer_one_is_not_announced() {
    let mut fixture = fixture();
    let notifier = watched(&mut fixture);
    started(&mut fixture, "0.6.0");
    fixture.app.apply_updates_event(latest("0.8.0"));
    fixture.app.apply_updates_event(latest("0.7.0"));
    assert_eq!(
        notifier.calls(),
        vec![NotifierCall::Show(notice_of("0.8.0"))]
    );
}

#[test]
fn dismissing_hides_the_notice_and_withdraws_the_notification() {
    let mut fixture = fixture();
    let notifier = watched(&mut fixture);
    started(&mut fixture, "0.6.0");
    fixture.app.apply_updates_event(latest("0.7.0"));
    fixture.app.dismiss_update();
    assert_eq!(fixture.app.update_notice(), None);
    assert_eq!(
        notifier.calls().last(),
        Some(&NotifierCall::Withdraw(NoticeKey::Update))
    );
    fixture.app.apply_updates_event(latest("0.7.0"));
    assert_eq!(fixture.app.update_notice(), None);
    assert_eq!(notifier.calls().len(), 2);
    fixture.app.apply_updates_event(latest("0.8.0"));
    assert_eq!(
        fixture.app.update_notice().unwrap().version,
        version("0.8.0")
    );
    assert_eq!(
        notifier.calls().last(),
        Some(&NotifierCall::Show(notice_of("0.8.0")))
    );
}

#[test]
fn dismissing_with_no_notice_does_nothing() {
    let mut fixture = fixture();
    let notifier = watched(&mut fixture);
    started(&mut fixture, "0.6.0");
    fixture.app.dismiss_update();
    assert_eq!(notifier.calls(), vec![]);
    fixture.app.apply_updates_event(latest("0.7.0"));
    assert_eq!(
        fixture.app.update_notice().unwrap().version,
        version("0.7.0")
    );
}

#[test]
fn syncing_sessions_leaves_the_update_notification() {
    let mut fixture = fixture();
    let notifier = watched(&mut fixture);
    started(&mut fixture, "0.6.0");
    fixture.app.apply_updates_event(latest("0.7.0"));
    fixture.app.sync_notifications();
    assert_eq!(
        notifier.calls(),
        vec![NotifierCall::Show(notice_of("0.7.0"))]
    );
}

#[test]
fn the_link_goes_through_the_global_opener() {
    let url = "https://github.com/mhert/partitur/releases/tag/v0.7.0";
    let mut layer = SettingsLayer::default();
    layer
        .set(Level::Global, "link_opener", "firefox -P work")
        .unwrap();
    let opener = layer.link_opener().cloned().unwrap();
    let (backends, default) = single_claude();
    let mut fixture = fixture_global(
        MemoryStore::new(),
        backends,
        default,
        GlobalSettings {
            layer,
            ..GlobalSettings::default()
        },
    );
    started(&mut fixture, "0.6.0");
    assert_eq!(fixture.app.update_link(), None);
    fixture.app.apply_updates_event(latest("0.7.0"));
    assert_eq!(fixture.app.update_link(), Some((opener, url.to_owned())));

    let mut fixture = self::fixture();
    started(&mut fixture, "0.6.0");
    fixture.app.apply_updates_event(latest("0.7.0"));
    assert_eq!(
        fixture.app.update_link(),
        Some((LinkOpener::System, url.to_owned()))
    );
}

/// A second app loaded over `store`, as after a restart.
fn restarted(store: &MemoryStore) -> Fixture {
    let (backends, default) = single_claude();
    fixture_on(store.clone(), backends, default)
}

#[test]
fn a_dismissal_survives_a_restart() {
    let mut first = fixture();
    started(&mut first, "0.6.0");
    first.app.apply_updates_event(latest("0.7.0"));
    first.app.dismiss_update();
    assert!(apply_store(&mut first.app, &first.store).is_empty());

    let mut second = restarted(&first.store);
    started(&mut second, "0.6.0");
    second.app.apply_updates_event(latest("0.7.0"));
    assert_eq!(second.app.update_notice(), None);
    second.app.apply_updates_event(latest("0.8.0"));
    assert_eq!(
        second.app.update_notice().map(|notice| notice.version),
        Some(version("0.8.0"))
    );
}

#[test]
fn a_dismissal_is_saved_once_through_the_queue() {
    let store = MemoryStore::held();
    let mut fixture = fixture_with(store.clone());
    started(&mut fixture, "0.6.0");
    fixture.app.apply_updates_event(latest("0.7.0"));
    assert_eq!(store.held_commands(), 0);
    fixture.app.dismiss_update();
    assert_eq!(store.held_commands(), 1);
    fixture.app.dismiss_update();
    assert_eq!(store.held_commands(), 1);
    store.release();
    assert_eq!(store.dismissed_update(), Some("0.7.0".to_owned()));
}

#[test]
fn a_failed_dismissal_write_is_reported_and_still_holds() {
    let mut fixture = fixture();
    started(&mut fixture, "0.6.0");
    fixture.app.apply_updates_event(latest("0.7.0"));
    fixture.store.fail_next_update_save();

    fixture.app.dismiss_update();

    let events = fixture.store.take_events();
    assert_eq!(events.len(), 1);
    assert!(matches!(
        fixture.app.apply_store_event(events[0].clone()),
        Err(AppError::Store(_))
    ));
    assert_eq!(fixture.app.update_notice(), None);
}

#[test]
fn a_saved_dismissal_hides_its_release_from_the_start() {
    let store = MemoryStore::new();
    store.set_dismissed_update("0.7.0");
    let mut fixture = restarted(&store);
    started(&mut fixture, "0.6.0");
    fixture.app.apply_updates_event(latest("0.7.0"));
    assert_eq!(fixture.app.update_notice(), None);
}

#[test]
fn a_corrupt_dismissal_does_not_stop_the_start() {
    let store = MemoryStore::new();
    store.set_dismissed_update("0.7.0");
    store.fail_next_update_load();
    let mut fixture = restarted(&store);
    started(&mut fixture, "0.6.0");
    fixture.app.apply_updates_event(latest("0.7.0"));
    assert_eq!(
        fixture.app.update_notice().map(|notice| notice.version),
        Some(version("0.7.0"))
    );
}

#[test]
fn a_dismissal_that_is_no_version_counts_as_none() {
    let store = MemoryStore::new();
    store.set_dismissed_update("nope");
    let mut fixture = restarted(&store);
    started(&mut fixture, "0.6.0");
    fixture.app.apply_updates_event(latest("0.7.0"));
    assert_eq!(
        fixture.app.update_notice().map(|notice| notice.version),
        Some(version("0.7.0"))
    );
}

#[test]
fn a_check_switched_off_never_checks() {
    let mut fixture = fixture();
    let updates = started(&mut fixture, "0.6.0");
    fixture.app.set_update_check(false);
    fixture.clock.advance(FIRST_CHECK_AFTER + 2 * CHECK_EVERY);
    fixture.app.tick();
    assert_eq!(updates.checks(), 0);

    fixture.app.apply_updates_event(latest("0.7.0"));

    assert_eq!(fixture.app.update_notice(), None);
}

#[test]
fn switching_on_checks_after_the_first_delay() {
    let mut fixture = fixture();
    let updates = started(&mut fixture, "0.6.0");
    fixture.app.set_update_check(false);
    fixture.clock.advance(5_000);
    fixture.app.set_update_check(true);
    fixture.clock.advance(FIRST_CHECK_AFTER - 1);
    fixture.app.tick();
    assert_eq!(updates.checks(), 0);
    fixture.clock.advance(1);
    fixture.app.tick();
    assert_eq!(updates.checks(), 1);
}

#[test]
fn switching_on_while_on_keeps_the_schedule() {
    let mut fixture = fixture();
    let updates = started(&mut fixture, "0.6.0");
    fixture.clock.advance(FIRST_CHECK_AFTER);
    fixture.app.set_update_check(true);
    fixture.app.tick();
    assert_eq!(updates.checks(), 1);
}

#[test]
fn switching_off_hides_the_notice() {
    let mut fixture = fixture();
    let notifier = watched(&mut fixture);
    let _updates = after_first_check(&mut fixture);
    fixture.app.apply_updates_event(latest("0.7.0"));
    assert!(fixture.app.update_notice().is_some());
    let posted = notifier.calls().len();

    fixture.app.set_update_check(false);

    assert_eq!(fixture.app.update_notice(), None);
    assert!(
        notifier.calls().len() > posted,
        "the notification is withdrawn"
    );
}

#[test]
fn switching_off_during_a_check_lets_the_next_one_start_after_switching_on() {
    let mut fixture = fixture();
    let updates = after_first_check(&mut fixture);
    fixture.app.set_update_check(false);
    fixture.app.set_update_check(true);
    fixture.clock.advance(FIRST_CHECK_AFTER);
    fixture.app.tick();
    assert_eq!(updates.checks(), 2);
}
