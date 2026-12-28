//! The first stage of the check that lets an orchestrator run shell commands that do not write
//! inside its repositories: a conservative lexer that splits a command into its simple commands,
//! and a fixed table of known read-only commands.
//!
//! The rule of both parts is that doubt refuses. A command the lexer cannot read completely, or
//! one the table does not know, is not allowed here; it only goes on to a later check or to the
//! user, so a refusal costs a question while a wrong allowance could change code.
mod answer;
mod lex;
mod outcome;
mod pattern;
mod prompt;
mod table;
#[cfg(test)]
mod tests;

pub use answer::read_answer;
#[cfg(test)]
pub(crate) use lex::pattern_words;
pub(crate) use lex::simple_commands;
pub use outcome::{CheckOutcome, CheckReason, CommandVerdict};
pub use pattern::AllowedCommands;
pub use prompt::{CheckFacts, check_prompt};
pub(crate) use table::built_in;

use crate::settings::SettingError;
use serde::{Deserialize, Serialize};

/// The model that judges an orchestrator's commands: a backend of `config.toml` and one of its
/// models, written `<backend>/<model>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckModel {
    /// The backend's name.
    pub backend: String,
    /// The model's id on that backend.
    pub model: String,
}

impl std::fmt::Display for CheckModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.backend, self.model)
    }
}

impl CheckModel {
    /// Reads `value` as `<backend>/<model>`; the model may itself hold `/`.
    ///
    /// # Errors
    ///
    /// Returns [`SettingError::CheckModel`] when `value` has no `/` or either side is empty.
    pub fn parse(value: &str) -> Result<Self, SettingError> {
        value
            .split_once('/')
            .filter(|(backend, model)| !backend.is_empty() && !model.is_empty())
            .map(|(backend, model)| Self {
                backend: backend.to_owned(),
                model: model.to_owned(),
            })
            .ok_or_else(|| SettingError::CheckModel(value.to_owned()))
    }
}

/// Whether `command` is read completely by the lexer and every simple command of it is a
/// built-in read-only command or matches one of the user's `allowed` patterns.
#[must_use]
pub fn passes(command: &str, allowed: &AllowedCommands) -> bool {
    simple_commands(command).is_some_and(|parts| {
        parts
            .iter()
            .all(|words| built_in(words) || allowed.allows(words))
    })
}
