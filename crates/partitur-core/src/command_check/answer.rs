//! Reading the command checker's reply into a verdict.
//!
//! The reply is output of a model that read untrusted text, so only one clean answer counts: a
//! single JSON object, optionally inside one code fence, whose `verdict` is a known word. Anything
//! else, including a reply that is too long, has text around the object or holds a second value,
//! is [`CommandVerdict::Unsure`], and the user is then asked.
use serde_json::{Deserializer, Value};

/// The longest reply, in bytes, that is read at all.
const MAX_REPLY_BYTES: usize = 4096;
/// The most characters of a reason that are kept.
const MAX_REASON_CHARS: usize = 200;
/// The reason shown when the checker gave none.
const NO_REASON: &str = "no reason given";

/// What the checker judged about one command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandVerdict {
    /// The command writes under a protected folder; the string says why.
    Writes(String),
    /// The command writes nothing under a protected folder.
    NoWrites,
    /// The checker was unsure, or its reply was not one clean known verdict.
    Unsure,
}

/// Reads the checker's `reply` into a verdict; anything but one clean known verdict is
/// [`CommandVerdict::Unsure`].
#[must_use]
pub fn read_answer(reply: &str) -> CommandVerdict {
    let reply = reply.trim();
    if reply.len() > MAX_REPLY_BYTES {
        return CommandVerdict::Unsure;
    }
    let body = unfenced(reply);
    let mut values = Deserializer::from_str(body).into_iter::<Value>();
    let (Some(Ok(value)), None) = (values.next(), values.next()) else {
        return CommandVerdict::Unsure;
    };
    match value.get("verdict").and_then(Value::as_str) {
        Some("writes") => CommandVerdict::Writes(reason(&value)),
        Some("no_writes") => CommandVerdict::NoWrites,
        _ => CommandVerdict::Unsure,
    }
}

/// `reply` without one surrounding code fence and its language tag, if it has one.
fn unfenced(reply: &str) -> &str {
    reply
        .strip_prefix("```")
        .and_then(|inner| inner.strip_suffix("```"))
        .map_or(reply, |inner| {
            inner
                .trim_start_matches(|c: char| c.is_ascii_alphabetic())
                .trim()
        })
}

/// The `reason` of a `writes` answer, cut to its limit.
fn reason(value: &Value) -> String {
    value
        .get("reason")
        .and_then(Value::as_str)
        .map(plain_line)
        .filter(|reason| !reason.is_empty())
        .map_or_else(
            || NO_REASON.to_owned(),
            |reason| reason.chars().take(MAX_REASON_CHARS).collect(),
        )
}

/// `text` with every control character made a space, runs of whitespace made one space and
/// both ends trimmed, so a reason is one plain line.
fn plain_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
