use super::*;

/// The notice of `id` reading `body`.
fn notice(id: &SessionId, body: &str) -> Notice {
    Notice {
        key: NoticeKey::Session(id.clone()),
        summary: "Session".into(),
        body: body.into(),
    }
}

/// What `id` stands at when it notifies for `event` with a notice reading `body`.
#[expect(
    clippy::unnecessary_wraps,
    reason = "a standing is what the component takes, so the helper builds one whole"
)]
fn seen(event: NotifyEvent, id: &SessionId, body: &str) -> Seen {
    Some((event, notice(id, body)))
}

/// The key of the notice of `id`.
fn key(id: &SessionId) -> NoticeKey {
    NoticeKey::Session(id.clone())
}

/// Notices with `a` idle, after the quiet first sync.
fn synced(a: &SessionId) -> SessionNotices {
    let mut notices = SessionNotices::new(HashSet::new());
    let changes = notices.sync(vec![(a.clone(), seen(NotifyEvent::Idle, a, "idle"))]);
    assert!(changes.is_empty());
    notices
}

#[test]
fn the_first_sync_is_quiet_except_for_sessions_interrupted_at_start() {
    let (a, b) = (SessionId::new(), SessionId::new());
    let mut notices = SessionNotices::new(HashSet::from([b.clone()]));
    let changes = notices.sync(vec![
        (a.clone(), seen(NotifyEvent::Idle, &a, "idle")),
        (
            b.clone(),
            seen(NotifyEvent::Interrupted, &b, "was interrupted"),
        ),
    ]);
    assert_eq!(
        changes,
        vec![NoticeChange::Post {
            notice: notice(&b, "was interrupted"),
            rule: FocusRule::WhenAway
        }]
    );
}

#[test]
fn a_new_event_posts_and_the_same_event_with_new_text_replaces() {
    let a = SessionId::new();
    let mut notices = synced(&a);
    assert_eq!(
        notices.sync(vec![(a.clone(), seen(NotifyEvent::Failed, &a, "failed"))]),
        vec![NoticeChange::Post {
            notice: notice(&a, "failed"),
            rule: FocusRule::WhenAway
        }]
    );
    assert_eq!(
        notices.sync(vec![(a.clone(), seen(NotifyEvent::Failed, &a, "again"))]),
        vec![NoticeChange::Replace {
            notice: notice(&a, "again"),
            rule: FocusRule::WhenAway
        }]
    );
    assert_eq!(notices.known_event(&a), Some(NotifyEvent::Failed));
}

#[test]
fn nothing_to_tell_withdraws_and_no_change_does_nothing() {
    let a = SessionId::new();
    let mut notices = synced(&a);
    assert_eq!(
        notices.sync(vec![(a.clone(), None)]),
        vec![NoticeChange::Withdraw(key(&a))]
    );
    assert!(notices.sync(vec![(a.clone(), None)]).is_empty());
}

#[test]
fn a_session_that_left_is_withdrawn_and_forgotten() {
    let a = SessionId::new();
    let mut notices = synced(&a);
    assert_eq!(
        notices.sync(Vec::new()),
        vec![NoticeChange::Withdraw(key(&a))]
    );
    assert_eq!(notices.known_event(&a), None);
    assert!(notices.sync(Vec::new()).is_empty());
}

#[test]
fn opening_withdraws_the_session_and_its_children_that_ask_permission() {
    let (p, c1, c2) = (SessionId::new(), SessionId::new(), SessionId::new());
    let mut notices = SessionNotices::new(HashSet::new());
    notices.sync(vec![
        (p.clone(), seen(NotifyEvent::Running, &p, "running")),
        (c1.clone(), seen(NotifyEvent::ChildPermission, &c1, "asks")),
        (c2.clone(), seen(NotifyEvent::ChildIdle, &c2, "idle")),
    ]);
    let standing = seen(NotifyEvent::Idle, &p, "idle");
    assert_eq!(
        notices.opened(&p, &[c1.clone(), c2], Some(standing)),
        vec![
            NoticeChange::Withdraw(key(&p)),
            NoticeChange::Withdraw(key(&c1))
        ]
    );
    assert_eq!(notices.known_event(&p), Some(NotifyEvent::Idle));
}

#[test]
fn loading_before_the_first_sync_notes_nothing() {
    let a = SessionId::new();
    let mut notices = SessionNotices::new(HashSet::new());
    notices.loaded(&a, Some(seen(NotifyEvent::Idle, &a, "idle")));
    assert_eq!(notices.known_event(&a), None);
}

#[test]
fn loading_after_the_first_sync_counts_as_seen() {
    let a = SessionId::new();
    let mut notices = synced(&a);
    let proposal = seen(NotifyEvent::Proposal, &a, "proposes a session");
    notices.loaded(&a, Some(proposal.clone()));
    assert!(notices.sync(vec![(a.clone(), proposal)]).is_empty());
}

/// The parent lookup of a session whose parent is `parent`.
fn parent_is(parent: &SessionId) -> impl FnOnce(&SessionId) -> Option<SessionId> + '_ {
    move |_| Some(parent.clone())
}

#[test]
fn a_click_on_a_childs_permission_notice_opens_its_parent() {
    let (child, parent) = (SessionId::new(), SessionId::new());
    let mut notices = SessionNotices::new(HashSet::new());
    notices.sync(vec![(
        child.clone(),
        seen(NotifyEvent::ChildPermission, &child, "asks permission"),
    )]);

    assert_eq!(notices.to_open(&child, parent_is(&parent)), parent);
}

#[test]
fn a_click_on_a_childs_permission_notice_without_a_parent_opens_the_child() {
    let child = SessionId::new();
    let mut notices = SessionNotices::new(HashSet::new());
    notices.sync(vec![(
        child.clone(),
        seen(NotifyEvent::ChildPermission, &child, "asks permission"),
    )]);

    assert_eq!(notices.to_open(&child, |_| None), child);
}

#[test]
fn a_click_on_any_other_notice_opens_the_notified_session_without_asking_for_its_parent() {
    let parent = SessionId::new();
    for event in NotifyEvent::ALL
        .into_iter()
        .filter(|event| *event != NotifyEvent::ChildPermission)
    {
        let session = SessionId::new();
        let mut notices = SessionNotices::new(HashSet::new());
        notices.sync(vec![(session.clone(), seen(event, &session, "other"))]);

        let asked = std::cell::Cell::new(false);

        let opened = notices.to_open(&session, |_| {
            asked.set(true);
            Some(parent.clone())
        });
        assert_eq!(opened, session, "{event:?}");
        assert!(!asked.get(), "{event:?}");
    }
    let unknown = SessionId::new();
    let notices = SessionNotices::new(HashSet::new());
    assert_eq!(notices.to_open(&unknown, parent_is(&parent)), unknown);
}

#[test]
fn the_parent_is_asked_for_the_notified_session() {
    let child = SessionId::new();
    let mut notices = SessionNotices::new(HashSet::new());
    notices.sync(vec![(
        child.clone(),
        seen(NotifyEvent::ChildPermission, &child, "asks permission"),
    )]);
    let asked = std::cell::RefCell::new(None);

    notices.to_open(&child, |id| {
        asked.replace(Some(id.clone()));
        None
    });
    assert_eq!(asked.into_inner(), Some(child));
}
