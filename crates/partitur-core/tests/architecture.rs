// This test reads the crate's own sources, which the crate's `clippy.toml` otherwise bans.
#![allow(clippy::unwrap_used, clippy::disallowed_methods)]

//! Checks the rules of `app.rs` ("How the app is built") that a scan of the sources can check:
//! a module under `app/` that is not a router or a test names no port, `ToolNotes` among them,
//! no concrete port type, no clock and not `App`, makes no random id, reads no time and calls
//! no `.send(`. It also fails a component that names `files_owner`, `git_owner` or `forget_git`;
//! only `ids.rs` is exempt from those three, and from `SessionId::new`, `ProjectId::new`,
//! `ProposalId::new`, `QuestionId::new` and `ReviewId::new`. The modules outside `app/` that
//! hold rules moved out of the router ([`MOVED_RULE_MODULES`]) get the same scan up to their
//! test module. No source file of the crate outside the router (`app.rs` and the files under
//! `app/route/`) and the tests holds an `impl` of `App`. Nothing else is exempt.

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
    "HostLinks",
    "NoHostLinks",
    "ToolNotes",
    "files_owner",
    "git_owner",
    "forget_git",
];

/// The paths a component module must not use: a component gets random ids from `Ids` and the
/// time as a value. The random ids are the constructors of every id type that `ids.rs` makes from
/// a UUID. Matched as plain substrings of lines that are not comments.
const FORBIDDEN_PATHS: &[&str] = &[
    "Instant::now",
    "SystemTime::now",
    "Uuid::new_v4",
    "rand::",
    ".send(",
    "ProjectId::new",
    "ProposalId::new",
    "QuestionId::new",
    "ReviewId::new",
    "SessionId::new",
    "ProjectId::default",
    "ProposalId::default",
    "QuestionId::default",
    "ReviewId::default",
    "SessionId::default",
];

/// The source files outside `app/` that hold rules moved out of the router. They get the same
/// scan as a component module, as paths relative to `src/`, but only on the code before their
/// test module (the first line that is `#[cfg(test)]` at the start of the line).
///
/// `project.rs` is left out: `discover_project` makes the id of the project it finds, which is
/// its job, so it names `ProjectId::new` for a legitimate reason.
const MOVED_RULE_MODULES: &[&str] = &[
    "session.rs",
    "view_model.rs",
    "git_card.rs",
    "review.rs",
    "orchestrator.rs",
];

/// The allocator `Ids`, which makes every random id of the app, as a path relative to `app/`. It
/// is the one module that may name the constructors in [`ID_ALLOCATOR_MAY`].
const ID_ALLOCATOR: &str = "ids.rs";

/// The forbidden names and paths the allocator may use: the constructors of session, project,
/// proposal, question and review ids and the methods that take an owner out of its own tables.
const ID_ALLOCATOR_MAY: &[&str] = &[
    "SessionId::new",
    "ProjectId::new",
    "ProposalId::new",
    "QuestionId::new",
    "ReviewId::new",
    "files_owner",
    "git_owner",
    "forget_git",
];

/// The directory the scan of the components starts in.
const APP_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/app");

/// The directory the scan for an `impl` of `App` starts in: the crate's sources.
const SRC_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src");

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
        .filter(|path| contains_path(&code, path));
    words.chain(paths).collect()
}

/// What `source`, the file at `relative` under `app/`, breaks: nothing for a router file (one
/// under `route/`), else [`forbidden_in`], except that the allocator [`ID_ALLOCATOR`] may name
/// the paths in [`ID_ALLOCATOR_MAY`] and nothing else.
fn broken_in(relative: &str, source: &str) -> Vec<&'static str> {
    if relative.starts_with("route/") {
        return Vec::new();
    }
    let mut words = forbidden_in(source);
    if relative == ID_ALLOCATOR {
        words.retain(|word| !ID_ALLOCATOR_MAY.contains(word));
    }
    words
}

/// Whether `source`, the file at `relative` under `src/`, holds an `impl` of `App` though it is
/// no router file (`app.rs` or one under `app/route/`): a line outside of comments that starts
/// with `impl` and names `App` as a whole identifier.
fn impls_app_outside_the_router(relative: &str, source: &str) -> bool {
    if relative == "app.rs" || relative.starts_with("app/route/") {
        return false;
    }
    source
        .lines()
        .map(str::trim_start)
        .filter(|line| !line.starts_with("//"))
        .map(without_attributes)
        .any(|line| line.starts_with("impl") && contains_word(line, "App"))
}

/// `line` without the attributes (`#[cfg(test)]` and the like) that open it on the same line.
fn without_attributes(mut line: &str) -> &str {
    while line.starts_with("#[") {
        match line.find(']') {
            Some(end) => line = line[end + 1..].trim_start(),
            None => break,
        }
    }
    line
}

/// Whether `path` occurs in `text`; one that starts with a letter or underscore needs no letter,
/// digit or underscore before it, so `rand::` is not found in `operand::`.
fn contains_path(text: &str, path: &str) -> bool {
    let is_part = |c: char| c.is_alphanumeric() || c == '_';
    let starts_a_name = path.chars().next().is_some_and(is_part);
    text.match_indices(path)
        .any(|(at, _)| !(starts_a_name && text[..at].chars().next_back().is_some_and(is_part)))
}

/// `source` up to its test module: the text before the first line that is `#[cfg(test)]`.
fn before_tests(source: &str) -> &str {
    match source.find("\n#[cfg(test)]\n") {
        Some(at) => &source[..at],
        None => source,
    }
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
/// no random id and reads no clock (the allocator aside).
#[test]
fn components_name_no_port_and_not_the_app() {
    let root = Path::new(APP_DIR);
    let mut files = Vec::new();
    scan(root, root, &mut files);
    let mut broken = Vec::new();
    for file in files {
        let relative = file.to_string_lossy().replace('\\', "/");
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

/// The allocator may make session, project, proposal, question and review ids, which no other
/// module may, and still not read the clock or name a port.
#[test]
fn the_allocator_alone_makes_the_random_ids_and_still_reads_no_clock() {
    assert!(broken_in(ID_ALLOCATOR, "let id = SessionId::new();").is_empty());
    assert!(broken_in(ID_ALLOCATOR, "ProjectId::new()").is_empty());
    assert!(broken_in(ID_ALLOCATOR, "ReviewId::new()").is_empty());
    assert!(broken_in(ID_ALLOCATOR, "ProposalId::new()").is_empty());
    assert!(broken_in(ID_ALLOCATOR, "QuestionId::new()").is_empty());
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

/// A module under `app/` that is no router fails when it names `App`, a port or the clock, or
/// reads the time, the allocator included; a router file under `route/` may.
#[test]
fn a_module_that_is_no_router_fails_on_the_app_a_port_or_the_clock() {
    for (text, word) in [
        ("impl App {", "App"),
        ("store: Box<dyn Store>,", "Store"),
        ("fn f(backend: &mut dyn Backend) {}", "Backend"),
        ("clock: &dyn Clock,", "Clock"),
        ("let now = Instant::now();", "Instant::now"),
    ] {
        assert_eq!(broken_in("settings.rs", text), vec![word], "{text}");
        assert_eq!(broken_in("draft/branch.rs", text), vec![word], "{text}");
        assert_eq!(broken_in(ID_ALLOCATOR, text), vec![word], "{text}");
        assert!(broken_in("route/settings.rs", text).is_empty(), "{text}");
    }
}

/// An `impl` of `App` outside `app.rs` and `app/route/` is caught, in `app/` and elsewhere in
/// the crate; one in a comment, or of another type, is not.
#[test]
fn an_impl_of_the_app_outside_the_router_is_caught() {
    for text in ["impl App {", "    impl App {", "impl Drop for App {"] {
        assert!(
            impls_app_outside_the_router("app/settings.rs", text),
            "{text}"
        );
        assert!(impls_app_outside_the_router("app/route.rs", text), "{text}");
        assert!(impls_app_outside_the_router("session.rs", text), "{text}");
        assert!(!impls_app_outside_the_router("app.rs", text), "{text}");
        assert!(
            !impls_app_outside_the_router("app/route/tools.rs", text),
            "{text}"
        );
    }
    for text in [
        "// impl App {",
        "/// See the `impl App` of the router.",
        "impl Apple {",
        "impl From<StoreError> for AppError {",
        "let app = App::load();",
    ] {
        assert!(!impls_app_outside_the_router("session.rs", text), "{text}");
    }
}

/// No source file of the crate but the router and the tests holds an `impl` of `App`.
#[test]
fn only_the_router_implements_the_app() {
    let root = Path::new(SRC_DIR);
    let mut files = Vec::new();
    scan(root, root, &mut files);
    let outside: Vec<String> = files
        .iter()
        .map(|file| file.to_string_lossy().replace('\\', "/"))
        .filter(|relative| {
            impls_app_outside_the_router(
                relative,
                &fs::read_to_string(root.join(relative)).unwrap(),
            )
        })
        .collect();
    assert!(
        outside.is_empty(),
        "impl App outside the router:\n{}",
        outside.join("\n")
    );
}

/// A component that draws an id through `Default` is caught, like one that calls `new`.
#[test]
fn a_component_that_draws_an_id_through_default_is_caught() {
    for id in [
        "ProjectId",
        "ProposalId",
        "QuestionId",
        "ReviewId",
        "SessionId",
    ] {
        let text = format!("let id = {id}::default();");
        assert_eq!(broken_in("other.rs", &text), vec![format!("{id}::default")]);
        assert_eq!(broken_in(ID_ALLOCATOR, &text).len(), 1, "{text}");
    }
}

/// A component that reads the system clock or makes a UUID or random number itself is caught; a
/// longer name that only ends the same way is not.
#[test]
fn a_component_that_reads_another_clock_or_draws_randomness_is_caught() {
    for (text, path) in [
        ("let now = SystemTime::now();", "SystemTime::now"),
        ("let id = Uuid::new_v4();", "Uuid::new_v4"),
        ("let n = rand::random::<u8>();", "rand::"),
        ("use rand::Rng;", "rand::"),
    ] {
        assert_eq!(broken_in("other.rs", text), vec![path], "{text}");
    }
    assert!(forbidden_in("let n = operand::value();").is_empty());
}

/// `ToolNotes` is a port: a component that names it is caught.
#[test]
fn a_component_that_names_the_tool_notes_is_caught() {
    assert_eq!(forbidden_in("notes: ToolNotes,"), vec!["ToolNotes"]);
    assert!(forbidden_in("fn tool_notes(&self) {}").is_empty());
}

/// A component that calls a reply (`ToolReply::send`) is caught; holding one is not.
#[test]
fn a_component_that_sends_a_reply_is_caught() {
    assert_eq!(forbidden_in("reply.send(Ok(text));"), vec![".send("]);
    assert!(forbidden_in("reply: Arc<dyn ToolReply>,").is_empty());
}

/// The modules outside `app/` that hold moved rules get the scan of a component module.
#[test]
fn the_modules_of_moved_rules_name_no_port_and_not_the_app() {
    let root = Path::new(SRC_DIR);
    let mut broken = Vec::new();
    for relative in MOVED_RULE_MODULES {
        let words = forbidden_in(before_tests(
            &fs::read_to_string(root.join(relative)).unwrap(),
        ));
        if !words.is_empty() {
            broken.push(format!("{relative} names {}", words.join(", ")));
        }
    }
    assert!(
        broken.is_empty(),
        "modules of moved rules break the rules:\n{}",
        broken.join("\n")
    );
}

/// An `impl` of `App` behind an attribute on the same line is caught.
#[test]
fn an_impl_of_the_app_behind_an_attribute_is_caught() {
    for text in [
        "#[cfg(test)] impl App {",
        "    #[cfg(test)] #[allow(dead_code)] impl App {",
    ] {
        assert!(impls_app_outside_the_router("session.rs", text), "{text}");
        assert!(!impls_app_outside_the_router("app.rs", text), "{text}");
    }
    assert!(!impls_app_outside_the_router(
        "session.rs",
        "#[cfg(test)] impl Apple {"
    ));
}

/// The scan of a module of moved rules stops at its test module, so a test may make ids.
#[test]
fn the_code_after_the_test_module_is_not_scanned() {
    let text = "fn f() {}\n#[cfg(test)]\nmod tests { fn t() { SessionId::new(); } }\n";
    assert_eq!(before_tests(text), "fn f() {}");
    assert!(forbidden_in(before_tests(text)).is_empty());
    assert_eq!(
        forbidden_in(before_tests("fn f() { SessionId::new(); }\n")),
        vec!["SessionId::new"]
    );
}
