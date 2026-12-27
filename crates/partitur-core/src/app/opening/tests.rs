#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use super::*;
use crate::project::discover_project;
use crate::testing::{at, at_host};

/// The listing of an empty folder whose canonical path is `root`.
fn listing(root: &str) -> ProjectListing {
    ProjectListing {
        root: at(root),
        entries: Vec::new(),
        children: Vec::new(),
    }
}

/// A project found in the empty folder `root`.
fn project(root: &str) -> Project {
    discover_project(&listing(root))
}

/// What resolving `given` found: its canonical form `canonical`.
fn resolved(given: &str, canonical: &str) -> ResolvedPath {
    ResolvedPath {
        given: at(given),
        canonical: Some(at(canonical)),
        is_symlink: false,
        present: true,
    }
}

/// The answers of a scan that found `listing`, with the known roots resolved as `resolved`.
fn scanned(listing: ProjectListing, resolved: Vec<ResolvedPath>) -> FilesAnswers {
    vec![
        Ok(FilesAnswer::Scanned(listing)),
        Ok(FilesAnswer::Resolved(resolved)),
    ]
}

/// The node of the folder `folder` being opened.
fn node(folder: &str) -> OpeningNode {
    OpeningNode {
        name: display_name(&at(folder)),
        folder: at(folder),
    }
}

/// Opens the new folder `/work/shop` with no project known, takes its scan in, and returns the
/// openings, the ids, the request of the settings read and the id of the new project.
fn reading_shop() -> (Openings, Ids, FilesRequestId, ProjectId) {
    let mut openings = Openings::default();
    let mut ids = Ids::new();
    let ask = openings.open(&at("/work/shop"), &[], &mut ids);
    assert!(ask.is_some());
    let effects = openings
        .answered(
            FilesRequestId(1),
            scanned(listing("/work/shop"), Vec::new()),
            &[],
            &mut ids,
        )
        .unwrap();
    let [OpeningEffect::Ask(ask)] = effects.as_slice() else {
        panic!("expected the settings to be asked for, got {effects:?}");
    };
    let [FilesQuery::Settings(project)] = ask.queries.as_slice() else {
        panic!("expected a settings read, got {ask:?}");
    };
    (openings, ids, ask.request, project.clone())
}

#[test]
fn opening_a_folder_scans_it_and_resolves_the_known_roots() {
    let mut openings = Openings::default();
    let mut ids = Ids::new();
    let projects = [project("/work/a"), project("/work/b")];

    let ask = openings.open(&at("/work/shop"), &projects, &mut ids);

    assert_eq!(
        ask,
        Some(FilesAsk {
            request: FilesRequestId(1),
            queries: vec![
                FilesQuery::Scan(at("/work/shop")),
                FilesQuery::Resolve(vec![at("/work/a"), at("/work/b")]),
            ],
        })
    );
    assert_eq!(
        ids.files_owner(FilesRequestId(1)),
        Some(FilesOwner::Opening)
    );
    assert_eq!(openings.nodes(), [node("/work/shop")]);
    assert_eq!(openings.nodes()[0].name, "shop");
}

#[test]
fn a_folder_being_opened_is_not_asked_about_again() {
    let mut openings = Openings::default();
    let mut ids = Ids::new();
    openings.open(&at("/work/shop"), &[], &mut ids);

    let again = openings.open(&at("/work/shop"), &[], &mut ids);

    assert_eq!(again, None);
    assert_eq!(ids.files(FilesOwner::Lookups), FilesRequestId(2));
    assert_eq!(openings.nodes(), [node("/work/shop")]);
}

#[test]
fn a_scan_of_a_known_root_reopens_the_project() {
    let mut openings = Openings::default();
    let mut ids = Ids::new();
    let projects = [project("/work/a"), project("/work/shop")];
    openings.open(&at("/work/shop"), &projects, &mut ids);

    let effects = openings.answered(
        FilesRequestId(1),
        scanned(
            listing("/work/shop"),
            vec![
                resolved("/work/a", "/work/a"),
                resolved("/work/shop", "/work/shop"),
            ],
        ),
        &projects,
        &mut ids,
    );

    assert_eq!(
        effects,
        Ok(vec![OpeningEffect::Reopen {
            project: projects[1].id.clone(),
            listing: listing("/work/shop"),
        }])
    );
    assert!(openings.nodes().is_empty());
    assert_eq!(ids.files(FilesOwner::Lookups), FilesRequestId(2));
}

#[test]
fn a_scan_that_resolves_to_a_known_project_reopens_it() {
    let mut openings = Openings::default();
    let mut ids = Ids::new();
    let projects = [project("/work/link")];
    openings.open(&at("/work/link"), &projects, &mut ids);

    let effects = openings.answered(
        FilesRequestId(1),
        scanned(
            listing("/real/shop"),
            vec![resolved("/work/link", "/real/shop")],
        ),
        &projects,
        &mut ids,
    );

    assert_eq!(
        effects,
        Ok(vec![OpeningEffect::Reopen {
            project: projects[0].id.clone(),
            listing: listing("/real/shop"),
        }])
    );
    assert!(openings.nodes().is_empty());
}

#[test]
fn a_scan_of_a_new_folder_asks_for_its_settings() {
    let (openings, mut ids, request, _) = reading_shop();

    assert_eq!(request, FilesRequestId(2));
    assert_eq!(ids.files_owner(request), Some(FilesOwner::Opening));
    assert_eq!(openings.nodes(), [node("/work/shop")]);
}

#[test]
fn a_second_scan_of_a_folder_still_being_read_leaves_it() {
    let (mut openings, mut ids, _, _) = reading_shop();
    let ask = openings.open(&at("/work/link"), &[], &mut ids);
    assert_eq!(ask.map(|ask| ask.request), Some(FilesRequestId(3)));

    let effects = openings.answered(
        FilesRequestId(3),
        scanned(listing("/work/shop"), Vec::new()),
        &[],
        &mut ids,
    );

    assert_eq!(effects, Ok(Vec::new()));
    assert_eq!(ids.files(FilesOwner::Lookups), FilesRequestId(4));
    assert_eq!(openings.nodes(), [node("/work/shop")]);
}

#[test]
fn the_settings_add_the_project() {
    let (mut openings, mut ids, request, project) = reading_shop();
    let settings = ProjectSettings::default();

    let effects = openings.answered(
        request,
        vec![Ok(FilesAnswer::Settings(settings.clone()))],
        &[],
        &mut ids,
    );

    assert_eq!(
        effects,
        Ok(vec![OpeningEffect::Add {
            project: discover_project_as(project, &listing("/work/shop")),
            settings: Ok(settings),
        }])
    );
    assert!(openings.nodes().is_empty());
}

#[test]
fn settings_that_cannot_be_read_still_add_the_project() {
    let (mut openings, mut ids, request, project) = reading_shop();
    let error = FilesError::Settings("line 1: expected a table".into());

    let effects = openings.answered(request, vec![Err(error.clone())], &[], &mut ids);

    assert_eq!(
        effects,
        Ok(vec![OpeningEffect::Add {
            project: discover_project_as(project, &listing("/work/shop")),
            settings: Err(error.to_string()),
        }])
    );
    assert!(openings.nodes().is_empty());
}

#[test]
fn a_failed_scan_ends_the_opening_with_its_error() {
    let mut openings = Openings::default();
    let mut ids = Ids::new();
    openings.open(&at("/work/shop"), &[], &mut ids);
    let error = FilesError::NotADirectory {
        path: at("/work/shop"),
    };

    let effects = openings.answered(FilesRequestId(1), vec![Err(error.clone())], &[], &mut ids);

    assert_eq!(effects, Err(error));
    assert!(openings.nodes().is_empty());
}

#[test]
fn answers_that_answer_nothing_end_the_opening() {
    let mut openings = Openings::default();
    let mut ids = Ids::new();
    openings.open(&at("/work/shop"), &[], &mut ids);

    let effects = openings.answered(FilesRequestId(1), Vec::new(), &[], &mut ids);

    assert_eq!(
        effects,
        Err(FilesError::Unavailable("the scan was not answered".into()))
    );
    assert!(openings.nodes().is_empty());
}

#[test]
fn an_answer_to_no_opening_changes_nothing() {
    let mut openings = Openings::default();
    let mut ids = Ids::new();
    openings.open(&at("/work/shop"), &[], &mut ids);

    let effects = openings.answered(
        FilesRequestId(99),
        scanned(listing("/work/shop"), Vec::new()),
        &[],
        &mut ids,
    );

    assert_eq!(effects, Ok(Vec::new()));
    assert_eq!(openings.nodes(), [node("/work/shop")]);
    assert_eq!(ids.files(FilesOwner::Lookups), FilesRequestId(2));
}

/// A project found in the empty folder `root` of the host `host`.
fn on_the_host(root: &str) -> Project {
    discover_project(&ProjectListing {
        root: at_host("host", root),
        ..listing(root)
    })
}

#[test]
fn opening_resolves_only_the_projects_of_the_same_machine() {
    let mut openings = Openings::default();
    let projects = [project("/a"), on_the_host("/b")];

    let ask = openings.open(&at("/c"), &projects, &mut Ids::new());

    assert_eq!(
        ask.unwrap().queries,
        [
            FilesQuery::Scan(at("/c")),
            FilesQuery::Resolve(vec![at("/a")]),
        ]
    );
}

#[test]
fn a_project_of_another_machine_is_not_found_again() {
    let mut openings = Openings::default();
    let mut ids = Ids::new();
    let projects = [on_the_host("/w")];
    openings.open(&at("/w"), &projects, &mut ids);

    let effects = openings
        .answered(
            FilesRequestId(1),
            scanned(listing("/w"), Vec::new()),
            &projects,
            &mut ids,
        )
        .unwrap();

    let [OpeningEffect::Ask(ask)] = effects.as_slice() else {
        panic!("expected the settings of a new project to be asked for, got {effects:?}");
    };
    assert!(matches!(ask.queries.as_slice(), [FilesQuery::Settings(id)] if *id != projects[0].id));
}

#[test]
fn the_right_project_is_found_behind_one_of_another_machine() {
    let mut openings = Openings::default();
    let mut ids = Ids::new();
    let projects = [on_the_host("/x"), project("/link")];
    openings.open(&at("/w"), &projects, &mut ids);

    let effects = openings.answered(
        FilesRequestId(1),
        scanned(listing("/w"), vec![resolved("/link", "/w")]),
        &projects,
        &mut ids,
    );

    assert_eq!(
        effects,
        Ok(vec![OpeningEffect::Reopen {
            project: projects[1].id.clone(),
            listing: listing("/w"),
        }])
    );
}
