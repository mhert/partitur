//! The reason a connection ended, in the words both sides log and tell each other.

use std::error::Error;

use crate::access::breaks_the_line;

/// The most characters of a reason that are sent, shown or logged. The other side's version, which
/// it may hold, is as long as that side likes.
const MAX_REASON: usize = 500;

/// `error` and each error that caused it, joined by colons, at most [`MAX_REASON`] characters of
/// it. What JSON that was not understood says is left out, since it quotes the message. The other side
/// may have a part in the text, so a character that would break its line or turn it round is a space.
#[must_use]
pub(crate) fn reason(error: &dyn Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(source) = cause.filter(|source| !source.is::<serde_json::Error>()) {
        text.push_str(": ");
        text.push_str(&source.to_string());
        cause = source.source();
    }
    let harmless = |character| {
        if breaks_the_line(character) {
            ' '
        } else {
            character
        }
    };
    text.chars().take(MAX_REASON).map(harmless).collect()
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::*;

    #[test]
    fn a_reason_is_one_line_that_reads_forward() {
        let error = io::Error::other("full\r\ndisk \u{202e}kcab\u{2028}end");

        assert_eq!(reason(&error), "full  disk  kcab end");
    }
}
