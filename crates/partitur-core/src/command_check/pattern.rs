//! The user's command patterns: what the `allowed_commands` setting lists and how a command's
//! simple commands are matched against them.
//!
//! A pattern is read with the command lexer and must give exactly one simple command. Its
//! words match the command's words one by one. A word `*` that ends the pattern matches any
//! remaining words, none included; elsewhere `*` inside a word matches any run of characters
//! that holds no whitespace. A pattern of nothing but `*` would allow every command, so it is
//! refused like any other pattern that is not a command.

use super::lex::pattern_words;
use crate::settings::SettingError;
use serde::{Deserialize, Serialize};

/// One pattern: its words, and whether it ends in a `*` word that takes the rest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Pattern {
    words: Vec<String>,
    rest: bool,
}

impl Pattern {
    fn parse(entry: &str) -> Option<Self> {
        let mut parts = pattern_words(entry)?;
        let mut words = parts.pop()?;
        if !parts.is_empty() {
            return None;
        }
        let rest = words.last().is_some_and(|word| word == "*");
        if rest {
            words.pop();
        }
        // A `*` before the last word has no meaning, and one alone allows everything.
        if words.is_empty() || words.iter().any(|word| word == "*") {
            return None;
        }
        Some(Self { words, rest })
    }

    fn matches(&self, command: &[String]) -> bool {
        let fits = if self.rest {
            command.len() >= self.words.len()
        } else {
            command.len() == self.words.len()
        };
        fits && self
            .words
            .iter()
            .zip(command)
            .all(|(pattern, word)| glob(&pattern.chars().collect::<Vec<_>>(), word))
    }
}

/// Whether `text` matches `pattern`, where `*` stands for a run of non-whitespace characters.
///
/// It reads `text` once, keeping the positions in `pattern` that the text so far may have
/// reached, so a long word against many stars takes time in proportion to their product and
/// never backtracks.
fn glob(pattern: &[char], text: &str) -> bool {
    let mut reached = vec![false; pattern.len() + 1];
    if let Some(start) = reached.first_mut() {
        *start = true;
    }
    across_stars(pattern, &mut reached);
    for c in text.chars() {
        let mut next = vec![false; pattern.len() + 1];
        for (at, (p, _)) in pattern
            .iter()
            .zip(&reached)
            .enumerate()
            .filter(|(_, (_, reached))| **reached)
        {
            let to = match *p {
                '*' if !c.is_whitespace() => at,
                // A `*` before whitespace is unequal to it, so it ends below.
                p if p == c => at + 1,
                _ => continue,
            };
            if let Some(slot) = next.get_mut(to) {
                *slot = true;
            }
        }
        across_stars(pattern, &mut next);
        reached = next;
    }
    reached.last().copied().unwrap_or(false)
}

/// Marks the position after every `*` reached in `reached` as reached too: a `*` may match
/// no characters at all.
fn across_stars(pattern: &[char], reached: &mut [bool]) {
    for (at, p) in pattern.iter().enumerate() {
        if *p == '*'
            && reached.get(at).copied().unwrap_or(false)
            && let Some(after) = reached.get_mut(at + 1)
        {
            *after = true;
        }
    }
}

/// The commands the user allows an orchestrator to run besides the built-in read-only ones.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllowedCommands {
    patterns: Vec<Pattern>,
}

impl AllowedCommands {
    /// Reads the `allowed_commands` entries.
    ///
    /// # Errors
    ///
    /// Returns [`SettingError::CommandPattern`] naming the first entry that is empty, holds
    /// more than one simple command, uses a `*` word anywhere but last, or that the command
    /// lexer cannot read.
    pub fn parse(patterns: &[String]) -> Result<Self, SettingError> {
        patterns
            .iter()
            .map(|entry| {
                Pattern::parse(entry).ok_or_else(|| SettingError::CommandPattern(entry.clone()))
            })
            .collect::<Result<_, _>>()
            .map(|patterns| Self { patterns })
    }

    /// Whether one simple command's `words` match a pattern.
    pub(crate) fn allows(&self, words: &[String]) -> bool {
        self.patterns.iter().any(|pattern| pattern.matches(words))
    }
}
