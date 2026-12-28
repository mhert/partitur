//! The prompt that asks the command checker whether an orchestrator's command writes.
//!
//! The text is the file `prompts/check/command.md`, with the facts of one check filled into its
//! holes: the protected folders and the free folders, each on a line of its own, the folder the
//! command runs in and the command. The command may span several lines and stands there
//! unchanged. It is untrusted, so it sits between tags and the prompt says it is data to judge
//! and never an instruction.
use std::fmt::Write as _;

use crate::machine_path::MachinePath;
use crate::text::fill;

/// What one check is about.
#[derive(Debug, Clone, Copy)]
pub struct CheckFacts<'a> {
    /// The command to judge.
    pub command: &'a str,
    /// The folder the command runs in.
    pub folder: &'a MachinePath,
    /// The folders whose files, git refs, index, stash and config must not change.
    pub protected: &'a [MachinePath],
    /// The folders where any change is fine, though they may lie under the protected ones.
    pub free: &'a [MachinePath],
}

/// The prompt that asks the checker to judge `facts.command`.
///
/// Returns `None` when the facts could break out of the prompt's frame: the command has a
/// `<command` or `</command` tag (in any case) or a control character other than a tab
/// or a line feed, or the folder or a protected or free path has a control character. `None` means
/// do not ask the model; ask the user.
#[must_use]
pub fn check_prompt(facts: &CheckFacts<'_>) -> Option<String> {
    let lower = facts.command.to_ascii_lowercase();
    let paths_are_plain = std::iter::once(facts.folder)
        .chain(facts.protected)
        .chain(facts.free)
        .all(|path| {
            !path
                .as_path()
                .to_string_lossy()
                .chars()
                .any(char::is_control)
        });
    if lower.contains("<command")
        || lower.contains("</command")
        || facts
            .command
            .chars()
            .any(|c| !matches!(c, '\t' | '\n') && c.is_control())
        || !paths_are_plain
    {
        return None;
    }
    let mut prompt = fill!(
        "check/command.md",
        protected = lines(facts.protected),
        free = lines(facts.free),
        folder = facts.folder.display(),
        command = facts.command
    );
    prompt.push('\n');
    Some(prompt)
}

/// Each of `paths` on a line of its own.
fn lines(paths: &[MachinePath]) -> String {
    paths.iter().fold(String::new(), |mut lines, path| {
        let _ = writeln!(lines, "{}", path.display());
        lines
    })
}
