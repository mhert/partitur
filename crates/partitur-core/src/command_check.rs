//! The first stage of the check that lets an orchestrator run shell commands that do not write
//! inside its repositories: a conservative lexer that splits a command into its simple commands,
//! and a fixed table of known read-only commands.
//!
//! The rule of both parts is that doubt refuses. A command the lexer cannot read completely, or
//! one the table does not know, is not allowed here; it only goes on to a later check or to the
//! user, so a refusal costs a question while a wrong allowance could change code.
// Nothing outside the tests calls these until the later stages of the check exist.
#![cfg_attr(not(test), allow(dead_code, unused_imports))]

mod lex;
mod table;
#[cfg(test)]
mod tests;

pub(crate) use lex::{pattern_words, simple_commands};
pub(crate) use table::built_in;
