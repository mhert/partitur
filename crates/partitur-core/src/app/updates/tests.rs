#![allow(clippy::unwrap_used)]

use super::*;

fn release(text: &str) -> Release {
    Release {
        version: Version::parse(text).unwrap(),
        url: format!("https://github.com/mhert/partitur/releases/tag/v{text}"),
    }
}

/// A check with nothing dismissed, started at `1_000` for the running version `1.0.0`.
fn started() -> UpdateCheck {
    let mut check = UpdateCheck::new(None);
    check.start(Version::new(1, 0, 0), 1_000);
    check
}

#[test]
fn a_due_check_starts_once() {
    let mut check = started();
    assert!(check.tick(1_000 + FIRST_CHECK_AFTER - 1).is_empty());
    assert_eq!(
        check.tick(1_000 + FIRST_CHECK_AFTER),
        vec![UpdateEffect::Check]
    );
    assert!(check.tick(1_000 + FIRST_CHECK_AFTER + 1).is_empty());
}

#[test]
fn a_newer_release_is_posted_once() {
    let mut check = started();
    let effects = check.answered(UpdatesEvent::Latest(release("1.1.0")), 2_000);
    assert!(
        matches!(effects.as_slice(), [UpdateEffect::Post { notice, rule: FocusRule::WhenAway }] if notice.key == NoticeKey::Update && notice.summary == "Partitur 1.1.0 is available")
    );
    assert!(
        check
            .answered(UpdatesEvent::Latest(release("1.1.0")), 3_000)
            .is_empty()
    );
}

#[test]
fn dismissing_saves_before_it_withdraws() {
    let mut check = started();
    check.answered(UpdatesEvent::Latest(release("1.1.0")), 2_000);
    assert_eq!(
        check.dismiss(),
        vec![
            UpdateEffect::SaveDismissed("1.1.0".into()),
            UpdateEffect::Withdraw(NoticeKey::Update)
        ]
    );
    assert_eq!(check.notice(), None);
    assert!(check.dismiss().is_empty());
}

#[test]
fn an_answer_is_ignored_while_off_or_not_started() {
    let mut fresh = UpdateCheck::new(None);
    assert!(
        fresh
            .answered(UpdatesEvent::Latest(release("9.0.0")), 5)
            .is_empty()
    );
    let mut check = started();
    check.tick(1_000 + FIRST_CHECK_AFTER);
    assert_eq!(
        check.set_enabled(false, 1_100),
        vec![UpdateEffect::Withdraw(NoticeKey::Update)]
    );
    assert!(
        check
            .answered(UpdatesEvent::Latest(release("9.0.0")), 1_200)
            .is_empty()
    );
    assert_eq!(check.notice(), None);
}

#[test]
fn a_failed_check_is_retried_after_an_hour_and_an_answered_one_after_a_day() {
    for (answer, wait) in [
        (UpdatesEvent::Failed("x".into()), RETRY_AFTER),
        (UpdatesEvent::Latest(release("1.0.0")), CHECK_EVERY),
    ] {
        let mut check = started();
        assert_eq!(
            check.tick(1_000 + FIRST_CHECK_AFTER),
            vec![UpdateEffect::Check]
        );
        check.answered(answer, 5_000);
        assert!(check.tick(5_000 + wait - 1).is_empty());
        assert_eq!(check.tick(5_000 + wait), vec![UpdateEffect::Check]);
    }
}

#[test]
fn stored_text_that_is_no_version_counts_as_none_dismissed() {
    let mut check = UpdateCheck::new(Some("nope".into()));
    check.start(Version::new(1, 0, 0), 1_000);
    check.answered(UpdatesEvent::Latest(release("1.1.0")), 2_000);
    assert_eq!(
        check.notice().map(|notice| notice.version),
        Some(Version::new(1, 1, 0))
    );
}
