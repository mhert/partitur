//! The first stage of the check that lets an orchestrator run shell commands that do not write
//! inside its repositories: a conservative lexer that splits a command into its simple commands,
//! and a fixed table of known read-only commands.
//!
//! The rule of both parts is that doubt refuses. A command the lexer cannot read completely, or
//! one the table does not know, is not allowed here; it only goes on to a later check or to the
//! user, so a refusal costs a question while a wrong allowance could change code.
mod lex;
mod pattern;
mod table;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use lex::pattern_words;
pub(crate) use lex::simple_commands;
pub use pattern::AllowedCommands;
pub(crate) use table::built_in;

#[cfg(test)]
use crate::settings::SettingError;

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
