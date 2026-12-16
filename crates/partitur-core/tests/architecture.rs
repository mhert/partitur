// This test reads the crate's own sources, which the crate's `clippy.toml` otherwise bans.
#![allow(clippy::unwrap_used, clippy::disallowed_methods)]

//! Checks the rules of `app.rs` ("How the app is built") that a scan of the sources can check:
//! a module under `app/` that is not a router or a test names no port, no concrete port type,
//! no clock, no way to make a session id or read the time, and not `App`. It also fails a
//! component that names `files_owner`, `git_owner` or `forget_git`; only `ids.rs` is exempt from
//! those three, and from `SessionId::new`, `ProjectId::new`, `ProposalId::new` and `ReviewId::new`.

use std::fs;
use std::path::{Path, PathBuf};

/// The names a component module must not use: `App`, the ports, the clock, the concrete port
/// types of the crate that are not test doubles (`NoUpdates` and its like) and the methods that
/// take a request's owner out of `Ids` (`files_owner`, `git_owner`, `forget_git`).
const FORBIDDEN: &[&str] = &[
    "App",
    "Backend",
    "Git",
    "Files",
    "StoreQueue",
    "Store",
    "ConfigFile",
    "ProjectSettingsFile",
    "Updates",
    "Notifier",
    "Clock",
    "NoConfigFile",
    "NoProjectSettingsFile",
    "NoUpdates",
    "NoNotifier",
    "files_owner",
    "git_owner",
    "forget_git",
];

/// The paths a component module must not use: a component gets random ids from `Ids` and the
/// time as a value. The random ids are the constructors of every id type that `ids.rs` makes from
/// a UUID. Matched as plain substrings of lines that are not comments.
const FORBIDDEN_PATHS: &[&str] = &[
    "Instant::now",
    "ProjectId::new",
    "ProposalId::new",
    "QuestionId::new",
    "ReviewId::new",
    "SessionId::new",
];

/// The modules under `app/` that do not follow the rules yet, as paths relative to `app/`. Each
/// step of the break-up removed the modules it converted; the list is empty and stays so.
const UNCONVERTED: &[&str] = &[];

/// The allocator `Ids`, which makes the random ids the components ask it for, as a path relative
/// to `app/`. It is the one module that may name the constructors in [`ID_ALLOCATOR_MAY`].
const ID_ALLOCATOR: &str = "ids.rs";

/// The forbidden names and paths the allocator may use: the constructors of session, project,
/// proposal and review ids and the methods that take an owner out of its own tables.
const ID_ALLOCATOR_MAY: &[&str] = &[
    "SessionId::new",
    "ProjectId::new",
    "ProposalId::new",
    "ReviewId::new",
    "files_owner",
    "git_owner",
    "forget_git",
];

/// The most entries [`UNCONVERTED`] may hold. It was lowered whenever an entry was removed, is 0
/// now and is never raised.
const UNCONVERTED_AT_MOST: usize = 0;

/// The router files that still hold a rule that depends on domain state, as paths relative to
/// `app/` and joined onto it, so `../app.rs` is `app.rs` itself. A source scan cannot tell a
/// rule from routing, so review keeps this list; the tests check only that it does not grow and
/// that every file on it exists.
const ROUTER_DEBT: &[&str] = &["../app.rs", "route/notices.rs"];

/// The most entries [`ROUTER_DEBT`] may hold. It is lowered whenever an entry is removed and
/// never raised.
const ROUTER_DEBT_AT_MOST: usize = 2;

/// The directory the scan starts in.
const APP_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/app");

/// The forbidden names that occur as a whole identifier in `source`, outside of comment lines,
/// in the order of [`FORBIDDEN`], followed by the forbidden paths that occur in it, in the order
/// of [`FORBIDDEN_PATHS`].
fn forbidden_in(source: &str) -> Vec<&'static str> {
    let code: String = source
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let words = FORBIDDEN
        .iter()
        .copied()
        .filter(|word| contains_word(&code, word));
    let paths = FORBIDDEN_PATHS
        .iter()
        .copied()
        .filter(|path| code.contains(path));
    words.chain(paths).collect()
}

/// What `source`, the file at `relative` under `app/`, breaks: [`forbidden_in`], except that the
/// allocator [`ID_ALLOCATOR`] may name the paths in [`ID_ALLOCATOR_MAY`] and nothing else.
fn broken_in(relative: &str, source: &str) -> Vec<&'static str> {
    let mut words = forbidden_in(source);
    if relative == ID_ALLOCATOR {
        words.retain(|word| !ID_ALLOCATOR_MAY.contains(word));
    }
    words
}

/// Whether `word` occurs in `text` with no letter, digit or underscore on either side.
fn contains_word(text: &str, word: &str) -> bool {
    let is_part = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(word).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + word.len()..].chars().next();
        !before.is_some_and(is_part) && !after.is_some_and(is_part)
    })
}

/// Every source file under `dir` that is not a test, as a path relative to `root`.
fn scan(root: &Path, dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            scan(root, &path, found);
            continue;
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if path.extension().is_some_and(|e| e == "rs")
            && name != "tests.rs"
            && name != "test_support.rs"
        {
            found.push(path.strip_prefix(root).unwrap().to_path_buf());
        }
    }
}

#[test]
fn a_port_name_as_a_whole_word_is_found() {
    assert_eq!(forbidden_in("port: Box<dyn Updates>,"), vec!["Updates"]);
    assert_eq!(forbidden_in("impl App {"), vec!["App"]);
}

#[test]
fn longer_names_and_comments_are_not_found() {
    let text = "/// See [`App::tick`].\n//! The Store port.\nfn f(e: BackendEvent, g: GitEvent) -> Result<StoreCommand, AppError> {}";
    assert!(forbidden_in(text).is_empty());
}

/// Every module under `app/` that is not a router or a test names no port and not `App`, makes
/// no random id and reads no clock (the allocator aside), unless it is still listed as unconverted.
#[test]
fn components_name_no_port_and_not_the_app() {
    let root = Path::new(APP_DIR);
    let mut files = Vec::new();
    scan(root, root, &mut files);
    let mut broken = Vec::new();
    for file in files {
        let relative = file.to_string_lossy().replace('\\', "/");
        if relative.starts_with("route/") || UNCONVERTED.contains(&relative.as_str()) {
            continue;
        }
        let words = broken_in(&relative, &fs::read_to_string(root.join(&file)).unwrap());
        if !words.is_empty() {
            broken.push(format!("{relative} names {}", words.join(", ")));
        }
    }
    assert!(
        broken.is_empty(),
        "components break the rules:\n{}",
        broken.join("\n")
    );
}

/// The list only shrinks: a file on it that is clean, or gone, must come off it. With the list
/// empty this checks nothing; it would bite again only if an entry returned, which
/// [`UNCONVERTED_AT_MOST`] forbids.
#[test]
fn every_unconverted_module_still_breaks_a_rule() {
    let root = Path::new(APP_DIR);
    for entry in UNCONVERTED {
        let read = fs::read_to_string(root.join(entry));
        assert!(read.is_ok(), "{entry} is gone: take it off UNCONVERTED");
        let text = read.unwrap();
        assert!(
            !forbidden_in(&text).is_empty(),
            "{entry} is clean: take it off UNCONVERTED"
        );
    }
}

/// The list never grows: adding a module to it would hide a rule it breaks.
// With the cap at 0 the comparison can only fail when the list holds an entry, which is the
// check; clippy flags a comparison with the least `usize`.
#[allow(clippy::absurd_extreme_comparisons)]
#[test]
fn the_unconverted_list_does_not_grow() {
    assert!(
        UNCONVERTED.len() <= UNCONVERTED_AT_MOST,
        "UNCONVERTED has {} entries, at most {UNCONVERTED_AT_MOST} are allowed",
        UNCONVERTED.len()
    );
}

/// A component that makes a session id itself is caught; one that only names the type is not.
#[test]
fn a_component_that_makes_a_session_id_is_caught() {
    assert!(!forbidden_in("let id = SessionId::new();").is_empty());
    assert!(forbidden_in("fn f(id: &SessionId) {}").is_empty());
}

/// A component that makes any other random id itself is caught.
#[test]
fn a_component_that_makes_a_random_id_is_caught() {
    for path in [
        "ProjectId::new",
        "QuestionId::new",
        "ProposalId::new",
        "ReviewId::new",
    ] {
        assert!(!forbidden_in(&format!("let id = {path}();")).is_empty());
    }
}

/// The allocator may make session, project, proposal and review ids, but no other random id, and
/// still not read the clock or name a port.
#[test]
fn the_allocator_may_only_make_session_project_proposal_and_review_ids() {
    assert!(broken_in(ID_ALLOCATOR, "let id = SessionId::new();").is_empty());
    assert!(broken_in(ID_ALLOCATOR, "ProjectId::new()").is_empty());
    assert!(broken_in(ID_ALLOCATOR, "ReviewId::new()").is_empty());
    assert!(broken_in(ID_ALLOCATOR, "ProposalId::new()").is_empty());
    assert_eq!(
        broken_in(ID_ALLOCATOR, "QuestionId::new()"),
        vec!["QuestionId::new"]
    );
    assert_eq!(
        broken_in("other.rs", "let id = ProposalId::new();"),
        vec!["ProposalId::new"]
    );
    assert_eq!(
        broken_in(ID_ALLOCATOR, "let now = Instant::now();"),
        vec!["Instant::now"]
    );
    assert_eq!(broken_in(ID_ALLOCATOR, "impl App {"), vec!["App"]);
    assert_eq!(
        broken_in("other.rs", "let id = ReviewId::new();"),
        vec!["ReviewId::new"]
    );
    assert_eq!(
        broken_in("other.rs", "let id = SessionId::new();"),
        vec!["SessionId::new"]
    );
}

/// A component that takes a request's owner out of `Ids` itself is caught, and the allocator may
/// name the methods that do it.
#[test]
fn a_component_that_takes_an_owner_is_caught() {
    for word in ["files_owner", "git_owner", "forget_git"] {
        assert_eq!(forbidden_in(&format!("ids.{word}(request)")), vec![word]);
        assert!(broken_in(ID_ALLOCATOR, &format!("fn {word}(&mut self) {{}}")).is_empty());
        assert_eq!(
            broken_in("other.rs", &format!("ids.{word}(request)")),
            vec![word]
        );
    }
    assert!(forbidden_in("fn owner_of_files(&self) {}").is_empty());
}

/// A component that reads the clock itself is caught.
#[test]
fn a_component_that_reads_the_clock_is_caught() {
    assert!(!forbidden_in("let now = Instant::now();").is_empty());
}

/// A component that names a concrete port type of the crate is caught.
#[test]
fn a_concrete_port_type_is_caught() {
    assert!(!forbidden_in("let updates = NoUpdates;").is_empty());
}

/// The router's list never grows: adding a file to it would hide a rule it breaks.
#[test]
fn router_debt_does_not_grow() {
    assert!(
        ROUTER_DEBT.len() <= ROUTER_DEBT_AT_MOST,
        "ROUTER_DEBT has {} entries, at most {ROUTER_DEBT_AT_MOST} are allowed",
        ROUTER_DEBT.len()
    );
}

/// A file that is gone must come off the list.
#[test]
fn every_router_debt_file_exists() {
    for entry in ROUTER_DEBT {
        assert!(
            Path::new(APP_DIR).join(entry).is_file(),
            "{entry} is gone: take it off ROUTER_DEBT"
        );
    }
}
