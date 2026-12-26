use super::*;

#[test]
fn each_kind_counts_on_its_own() {
    let mut ids = Ids::new();

    assert_eq!(ids.request(), RequestId(1));
    assert_eq!(ids.request(), RequestId(2));
    assert_eq!(ids.load(), LoadId(1));
    assert_eq!(ids.files(FilesOwner::Opening), FilesRequestId(1));
    assert_eq!(ids.config(), ConfigRequestId(1));
    assert_eq!(ids.git(GitOwner::EnvCheck), GitRequestId(1));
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
fn a_git_id_remembers_its_owner_once() {
    let mut ids = Ids::new();

    let reading = ids.git(GitOwner::EnvCheck);
    let hold = ids.git(GitOwner::Hold);

    assert_eq!(reading, GitRequestId(1));
    assert_eq!(hold, GitRequestId(2));
    assert_eq!(ids.git_owner(hold), Some(GitOwner::Hold));
    assert_eq!(ids.git_owner(reading), Some(GitOwner::EnvCheck));
    assert_eq!(ids.git_owner(reading), None);
    assert_eq!(ids.git_owner(hold), None);
    assert_eq!(ids.git_owner(GitRequestId(3)), None);
    assert!(ids.owns_no_git());
}

#[test]
fn a_forgotten_git_id_has_no_owner() {
    let mut ids = Ids::new();
    let request = ids.git(GitOwner::EnvCheck);
    assert!(!ids.owns_no_git());

    ids.forget_git(request);

    assert_eq!(ids.git_owner(request), None);
    assert!(ids.owns_no_git());
}

#[test]
fn session_ids_differ() {
    let mut ids = Ids::new();

    assert_ne!(ids.session(), ids.session());
}

#[test]
fn a_review_id_is_drawn_from_the_allocator() {
    let mut ids = Ids::new();

    assert_ne!(ids.review(), ids.review());
}

#[test]
fn a_proposal_id_is_drawn_from_the_allocator() {
    let mut ids = Ids::new();

    assert_ne!(ids.proposal(), ids.proposal());
}

#[test]
fn a_question_id_is_drawn_from_the_allocator() {
    let mut ids = Ids::new();

    assert_ne!(ids.question(), ids.question());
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

#[test]
fn the_connections_to_hosts_count_up() {
    let mut ids = Ids::new();

    assert_eq!((ids.host_link().0, ids.host_link().0), (1, 2));
}
