use super::*;

#[test]
fn a_sent_request_is_pending_for_its_session_only() {
    let mut requests = Requests::default();
    let (mine, other) = (SessionId::new(), SessionId::new());

    requests.sent(RequestId(1), mine.clone(), Request::Create);

    assert!(requests.any_for(&mine));
    assert!(!requests.any_for(&other));
    assert!(requests.holds(RequestId(1)));
    assert_eq!(requests.len(), 1);
}

#[test]
fn an_answered_request_gives_its_kind_once() {
    let mut requests = Requests::default();
    let id = SessionId::new();
    requests.sent(RequestId(1), id.clone(), Request::Load);

    assert_eq!(requests.answered(RequestId(1)), Some(Request::Load));
    assert_eq!(requests.answered(RequestId(1)), None);
    assert!(!requests.any_for(&id));
}

#[test]
fn an_unknown_request_gives_nothing() {
    let mut requests = Requests::default();
    requests.sent(RequestId(1), SessionId::new(), Request::Create);

    assert_eq!(requests.answered(RequestId(2)), None);
    assert!(requests.holds(RequestId(1)));
}

#[test]
fn forgetting_a_session_drops_its_requests_and_no_others() {
    let mut requests = Requests::default();
    let (a, b) = (SessionId::new(), SessionId::new());
    requests.sent(RequestId(1), a.clone(), Request::Create);
    requests.sent(RequestId(2), a.clone(), Request::Load);
    requests.sent(RequestId(3), b, Request::Create);

    requests.forget(&a);

    assert!(!requests.any_for(&a));
    assert_eq!(requests.answered(RequestId(1)), None);
    assert_eq!(requests.answered(RequestId(2)), None);
    assert_eq!(requests.answered(RequestId(3)), Some(Request::Create));
}
