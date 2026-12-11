#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::ids::SessionId;

fn hub() -> (Notifications, Vec<SessionId>) {
    (
        Notifications::new(),
        (0..3).map(|_| SessionId::new()).collect(),
    )
}

fn notice(ids: &[SessionId], n: usize) -> Notice {
    Notice {
        key: NoticeKey::Session(ids[n].clone()),
        summary: format!("s{n}"),
        body: format!("b{n}"),
    }
}

#[test]
fn held_until_the_first_focus_report_then_shown_when_away() {
    let (mut hub, ids) = hub();
    let a = notice(&ids, 0);
    assert!(hub.post(a.clone(), FocusRule::WhenAway).is_empty());
    assert_eq!(hub.set_focused(false), vec![NotifierEffect::Show(a)]);
    assert!(hub.take_attention());
    assert!(!hub.take_attention());
}

#[test]
fn held_notices_show_in_the_order_they_were_posted() {
    let (mut hub, ids) = hub();
    let (a, b) = (notice(&ids, 0), notice(&ids, 1));
    assert!(hub.post(a.clone(), FocusRule::WhenAway).is_empty());
    assert!(hub.post(b.clone(), FocusRule::WhenAway).is_empty());
    assert_eq!(
        hub.set_focused(false),
        vec![NotifierEffect::Show(a), NotifierEffect::Show(b)]
    );
}

#[test]
fn held_notices_are_dropped_when_the_first_report_is_focused() {
    let (mut hub, ids) = hub();
    assert!(hub.post(notice(&ids, 0), FocusRule::WhenAway).is_empty());
    assert!(hub.set_focused(true).is_empty());
    assert!(hub.set_focused(false).is_empty());
    assert!(!hub.take_attention());
}

#[test]
fn a_later_focus_report_does_not_show_anything() {
    let (mut hub, ids) = hub();
    assert!(hub.set_focused(true).is_empty());
    assert!(hub.post(notice(&ids, 0), FocusRule::WhenAway).is_empty());
    assert!(hub.set_focused(false).is_empty());
}

#[test]
fn a_held_notice_for_a_key_is_replaced_by_a_newer_one() {
    let (mut hub, ids) = hub();
    let mut a2 = notice(&ids, 0);
    a2.body = "other".into();
    assert!(hub.post(notice(&ids, 0), FocusRule::WhenAway).is_empty());
    assert!(hub.post(a2.clone(), FocusRule::WhenAway).is_empty());
    assert_eq!(hub.set_focused(false), vec![NotifierEffect::Show(a2)]);
}

#[test]
fn nothing_shows_while_focused() {
    let (mut hub, ids) = hub();
    assert!(hub.set_focused(true).is_empty());
    assert!(hub.post(notice(&ids, 0), FocusRule::WhenAway).is_empty());
    assert!(!hub.take_attention());
}

#[test]
fn a_stale_notice_is_withdrawn_when_its_key_changes_while_focused() {
    let (mut hub, ids) = hub();
    let a = notice(&ids, 0);
    let mut a2 = a.clone();
    a2.body = "other".into();
    assert!(hub.set_focused(false).is_empty());
    assert_eq!(
        hub.post(a.clone(), FocusRule::WhenAway),
        vec![NotifierEffect::Show(a.clone())]
    );
    assert!(hub.set_focused(true).is_empty());
    assert_eq!(
        hub.post(a2, FocusRule::WhenAway),
        vec![NotifierEffect::Withdraw(a.key.clone())]
    );
    assert!(!hub.is_shown(&a.key));
}

#[test]
fn an_equal_notice_while_focused_keeps_the_shown_one() {
    let (mut hub, ids) = hub();
    let a = notice(&ids, 0);
    assert!(hub.set_focused(false).is_empty());
    assert_eq!(
        hub.post(a.clone(), FocusRule::WhenAway),
        vec![NotifierEffect::Show(a.clone())]
    );
    assert!(hub.set_focused(true).is_empty());
    assert!(hub.post(a.clone(), FocusRule::WhenAway).is_empty());
    assert!(hub.is_shown(&a.key));
}

#[test]
fn always_shows_even_while_focused() {
    let (mut hub, ids) = hub();
    let a = notice(&ids, 0);
    assert!(hub.set_focused(true).is_empty());
    assert_eq!(
        hub.post(a.clone(), FocusRule::Always),
        vec![NotifierEffect::Show(a)]
    );
    assert!(hub.take_attention());
}

#[test]
fn always_shows_before_the_focus_is_known_and_leaves_nothing_held() {
    let (mut hub, ids) = hub();
    let a = notice(&ids, 0);
    assert!(hub.post(a.clone(), FocusRule::WhenAway).is_empty());
    assert_eq!(
        hub.post(a.clone(), FocusRule::Always),
        vec![NotifierEffect::Show(a)]
    );
    assert!(hub.set_focused(false).is_empty());
}

#[test]
fn the_same_notice_twice_shows_once() {
    let (mut hub, ids) = hub();
    let a = notice(&ids, 0);
    assert!(hub.set_focused(false).is_empty());
    assert_eq!(
        hub.post(a.clone(), FocusRule::WhenAway),
        vec![NotifierEffect::Show(a.clone())]
    );
    assert!(hub.take_attention());
    assert!(hub.post(a, FocusRule::WhenAway).is_empty());
    assert!(!hub.take_attention());
}

#[test]
fn a_new_notice_for_the_key_replaces() {
    let (mut hub, ids) = hub();
    let a = notice(&ids, 0);
    let mut a2 = a.clone();
    a2.body = "other".into();
    assert!(hub.set_focused(false).is_empty());
    assert_eq!(
        hub.post(a.clone(), FocusRule::WhenAway),
        vec![NotifierEffect::Show(a)]
    );
    assert_eq!(
        hub.post(a2.clone(), FocusRule::WhenAway),
        vec![NotifierEffect::Show(a2)]
    );
}

#[test]
fn withdraw_only_what_shows() {
    let (mut hub, ids) = hub();
    let a = notice(&ids, 0);
    assert!(hub.set_focused(false).is_empty());
    assert!(hub.withdraw(&a.key).is_empty());
    assert_eq!(
        hub.post(a.clone(), FocusRule::WhenAway),
        vec![NotifierEffect::Show(a.clone())]
    );
    assert!(hub.is_shown(&a.key));
    assert_eq!(
        hub.withdraw(&a.key),
        vec![NotifierEffect::Withdraw(a.key.clone())]
    );
    assert!(!hub.is_shown(&a.key));
}

#[test]
fn withdraw_drops_a_held_notice() {
    let (mut hub, ids) = hub();
    let a = notice(&ids, 0);
    assert!(hub.post(a.clone(), FocusRule::WhenAway).is_empty());
    assert!(hub.withdraw(&a.key).is_empty());
    assert!(hub.set_focused(false).is_empty());
}

#[test]
fn withdraw_leaves_other_keys_alone() {
    let (mut hub, ids) = hub();
    let (a, b) = (notice(&ids, 0), notice(&ids, 1));
    assert!(hub.post(a.clone(), FocusRule::WhenAway).is_empty());
    assert!(hub.post(b.clone(), FocusRule::WhenAway).is_empty());
    assert!(hub.withdraw(&a.key).is_empty());
    assert_eq!(hub.set_focused(false), vec![NotifierEffect::Show(b)]);
}

#[test]
fn replace_posts_nothing_when_nothing_is_held_or_shown() {
    let (mut hub, ids) = hub();
    assert!(hub.set_focused(false).is_empty());
    assert!(hub.replace(notice(&ids, 0), FocusRule::WhenAway).is_empty());
    assert!(!hub.is_shown(&notice(&ids, 0).key));
}

#[test]
fn replace_updates_a_held_notice() {
    let (mut hub, ids) = hub();
    let mut a2 = notice(&ids, 0);
    a2.body = "other".into();
    assert!(hub.post(notice(&ids, 0), FocusRule::WhenAway).is_empty());
    assert!(hub.replace(a2.clone(), FocusRule::WhenAway).is_empty());
    assert_eq!(hub.set_focused(false), vec![NotifierEffect::Show(a2)]);
}

#[test]
fn replace_updates_a_shown_notice() {
    let (mut hub, ids) = hub();
    let a = notice(&ids, 0);
    let mut a2 = a.clone();
    a2.body = "other".into();
    assert!(hub.set_focused(false).is_empty());
    assert_eq!(
        hub.post(a.clone(), FocusRule::WhenAway),
        vec![NotifierEffect::Show(a)]
    );
    assert_eq!(
        hub.replace(a2.clone(), FocusRule::WhenAway),
        vec![NotifierEffect::Show(a2)]
    );
}

#[test]
fn only_the_first_failure_is_reported() {
    let (mut hub, _ids) = hub();
    assert_eq!(hub.failed("x".into()), Some("x".into()));
    assert_eq!(hub.failed("y".into()), None);
}
