// This test reads the texts under `prompts/` and the sources that compile them in, which the
// crate's `clippy.toml` otherwise bans.
#![allow(clippy::unwrap_used, clippy::disallowed_methods)]

//! Checks every text file under `prompts/` at the workspace's root. Such a file ends in exactly
//! one line break and holds no carriage return, since its bytes are compiled in. It holds no tag
//! of Partitur's, which the code adds. And a source file of `partitur-core` or
//! `partitur-workflow` names its path below `prompts/` as a string, which is how a crate compiles
//! a text in, so no file lies there unused. `README.md` describes the folder and is left out.

use std::fs;
use std::path::{Path, PathBuf};

/// The workspace's root, seen from this crate.
const WORKSPACE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

/// The folders whose sources may compile a text in, relative to the workspace's root.
const SOURCES: [&str; 2] = ["crates/partitur-core/src", "crates/partitur-workflow/src"];

/// Adds every file under `folder`, at any depth, to `found`.
fn files_under(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files_under(&path, found);
        } else {
            found.push(path);
        }
    }
}

/// Whether `lower`, a text in lower case, holds the start of a tag of Partitur's.
fn tagged(lower: &str) -> bool {
    [
        "<partitur-",
        "</partitur-",
        "<child-message",
        "</child-message",
    ]
    .iter()
    .any(|tag| lower.contains(tag))
}

#[test]
fn every_text_file_is_well_formed_and_compiled_in() {
    let workspace = Path::new(WORKSPACE);
    let prompts = workspace.join("prompts");

    let mut source_files = Vec::new();
    for folder in SOURCES {
        files_under(&workspace.join(folder), &mut source_files);
    }
    let sources: String = source_files
        .iter()
        .filter(|path| path.extension().is_some_and(|extension| extension == "rs"))
        .map(|path| fs::read_to_string(path).unwrap())
        .collect();

    let mut texts = Vec::new();
    files_under(&prompts, &mut texts);
    texts.retain(|path| *path != prompts.join("README.md"));
    assert!(!texts.is_empty(), "no text under {}", prompts.display());

    for path in texts {
        let relative = path
            .strip_prefix(&prompts)
            .unwrap()
            .components()
            .map(|part| part.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.ends_with('\n') && !text.contains('\r'),
            "{relative}: line breaks"
        );
        assert_eq!(
            text.trim_ascii_end().len() + 1,
            text.len(),
            "{relative}: its end"
        );
        assert!(
            !tagged(&text.to_ascii_lowercase()),
            "{relative}: a tag of Partitur's"
        );
        assert!(
            sources.contains(&format!("\"{relative}\"")),
            "{relative}: no crate compiles it in"
        );
    }
}
