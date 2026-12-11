// This test reads the crate's own sources, which the crate's `clippy.toml` otherwise bans.
#![allow(clippy::unwrap_used, clippy::disallowed_methods)]

//! Checks the rules of `app.rs` ("How the app is built") that a scan of the sources can check:
//! a module under `app/` that is not a router or a test names no port, no clock and not `App`.

use std::fs;
use std::path::{Path, PathBuf};

/// The names a component module must not use: `App`, the ports and the clock.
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
];

/// The modules under `app/` that do not follow the rules yet, as paths relative to `app/`. Each
/// step of the break-up removes the modules it converts; the list only shrinks.
const UNCONVERTED: &[&str] = &[
    "cleanup.rs",
    "configure.rs",
    "context.rs",
    "draft.rs",
    "env_git.rs",
    "folders.rs",
    "git_work.rs",
    "live.rs",
    "lookups.rs",
    "opening.rs",
    "peers.rs",
    "prompt_drafts.rs",
    "proposal_options.rs",
    "question.rs",
    "reported.rs",
    "resolution.rs",
    "resume.rs",
    "review.rs",
    "scheduler.rs",
    "settings_dialog/backends.rs",
    "settings_dialog/project/events.rs",
    "settings_dialog/project.rs",
    "settings_dialog.rs",
    "settings_dialog/rules.rs",
    "split.rs",
    "titles.rs",
    "tools.rs",
    "unread.rs",
    "workflow.rs",
];

/// The most entries [`UNCONVERTED`] may hold. It is lowered whenever an entry is removed and
/// never raised.
const UNCONVERTED_AT_MOST: usize = 29;

/// The directory the scan starts in.
const APP_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/app");

/// The forbidden names that occur as a whole identifier in `source`, outside of comment lines,
/// in the order of [`FORBIDDEN`].
fn forbidden_in(source: &str) -> Vec<&'static str> {
    let code: String = source
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    FORBIDDEN
        .iter()
        .copied()
        .filter(|word| contains_word(&code, word))
        .collect()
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

/// Every module under `app/` that is not a router or a test names no port and not `App`,
/// unless it is still listed as unconverted.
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
        let words = forbidden_in(&fs::read_to_string(root.join(&file)).unwrap());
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

/// The list only shrinks: a file on it that is clean, or gone, must come off it.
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
#[test]
fn the_unconverted_list_does_not_grow() {
    assert!(
        UNCONVERTED.len() <= UNCONVERTED_AT_MOST,
        "UNCONVERTED has {} entries, at most {UNCONVERTED_AT_MOST} are allowed",
        UNCONVERTED.len()
    );
}
