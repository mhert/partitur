use super::*;

#[test]
fn each_kind_counts_on_its_own() {
    let mut ids = Ids::new();

    assert_eq!(ids.request(), RequestId(1));
    assert_eq!(ids.request(), RequestId(2));
    assert_eq!(ids.load(), LoadId(1));
    assert_eq!(ids.files(FilesOwner::Opening), FilesRequestId(1));
    assert_eq!(ids.config(), ConfigRequestId(1));
    assert_eq!(ids.git(), GitRequestId(1));
}

#[test]
fn a_files_id_remembers_its_owner_once() {
    let mut ids = Ids::new();

    let context = ids.files(FilesOwner::Context);
    let lookup = ids.files(FilesOwner::Lookups);

    assert_eq!(context, FilesRequestId(1));
    assert_eq!(lookup, FilesRequestId(2));
    assert_eq!(ids.files_owner(lookup), Some(FilesOwner::Lookups));
    assert_eq!(ids.files_owner(context), Some(FilesOwner::Context));
    assert_eq!(ids.files_owner(context), None);
    assert_eq!(ids.files_owner(lookup), None);
    assert_eq!(ids.files_owner(FilesRequestId(3)), None);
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
