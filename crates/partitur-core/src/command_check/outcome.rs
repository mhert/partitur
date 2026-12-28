//! What came of the check of one command: the checker's verdict with its reason, or why there is
//! none.
//!
//! Only two outcomes decide anything: a judged [`CommandVerdict::Writes`] rejects the command and
//! a judged [`CommandVerdict::NoWrites`] passes it. With every other one the user is asked. The
//! outcomes that are no verdict stay apart, so the user can be told which one it was.
//!
//! A reason is the text of a model that read an untrusted command, so [`CheckReason`] keeps it to
//! one short plain line however it came in, saved text included.

use serde::{Deserialize, Serialize};

/// The most characters of a reason that are kept.
const MAX_REASON_CHARS: usize = 200;
/// The reason shown when the checker gave none.
const NO_REASON: &str = "no reason given";

/// What the checker judged about one command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommandVerdict {
    /// The command writes under a protected folder.
    Writes,
    /// The command writes nothing under a protected folder.
    NoWrites,
    /// The checker could not tell.
    Unsure,
}

/// Why the checker judged as it did: one plain line of at most 200 characters, `no reason given`
/// when the checker gave none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub struct CheckReason(String);

impl CheckReason {
    /// The reason's text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<String> for CheckReason {
    /// Makes `text` a reason: every control character counts as a space, each run of whitespace
    /// becomes one space, and what is longer than the limit is cut.
    fn from(text: String) -> Self {
        let plain = text
            .split(|c: char| c.is_control() || c.is_whitespace())
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let cut: String = plain.chars().take(MAX_REASON_CHARS).collect();
        let line = cut.trim_end();
        Self(if line.is_empty() { NO_REASON } else { line }.to_owned())
    }
}

impl From<CheckReason> for String {
    fn from(reason: CheckReason) -> Self {
        reason.0
    }
}

/// What came of the check of one command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CheckOutcome {
    /// The checker answered with a verdict.
    Judged {
        /// Its verdict.
        verdict: CommandVerdict,
        /// Why it judged so.
        reason: CheckReason,
    },
    /// The checker did not answer in time.
    TimedOut,
    /// The checker's reply was not one clean known verdict.
    Unreadable,
    /// The checker failed, or its turn did.
    Failed,
    /// The command was not sent to the checker, since it could break out of the prompt's frame.
    NotSent,
}
