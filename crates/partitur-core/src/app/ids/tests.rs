use super::*;

#[test]
fn each_kind_counts_on_its_own() {
    let mut ids = Ids::new();

    assert_eq!(ids.request(), RequestId(1));
    assert_eq!(ids.request(), RequestId(2));
    assert_eq!(ids.load(), LoadId(1));
    assert_eq!(ids.files(), FilesRequestId(1));
    assert_eq!(ids.config(), ConfigRequestId(1));
    assert_eq!(ids.git(), GitRequestId(1));
}

#[test]
fn session_ids_differ() {
    let mut ids = Ids::new();

    assert_ne!(ids.session(), ids.session());
}

#[test]
fn project_ids_differ() {
    let mut ids = Ids::new();

    assert_ne!(ids.project(), ids.project());
}

#[test]
fn a_kind_counts_up() {
    let mut ids = Ids::new();

    let first = ids.request();
    let second = ids.request();

    assert_eq!(second.0, first.0 + 1);
}
