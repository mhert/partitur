//! The reason a connection ended, in the words both sides log and tell each other.

use std::error::Error;

/// The most characters of a reason that are sent, shown or logged. The other side's version, which
/// it may hold, is as long as that side likes.
const MAX_REASON: usize = 500;

/// `error` and each error that caused it, joined by colons, at most [`MAX_REASON`] characters of
/// it. What JSON that was not understood says is left out, since it quotes the message.
#[must_use]
pub(crate) fn reason(error: &dyn Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(source) = cause.filter(|source| !source.is::<serde_json::Error>()) {
        text.push_str(": ");
        text.push_str(&source.to_string());
        cause = source.source();
    }
    text.chars().take(MAX_REASON).collect()
}
