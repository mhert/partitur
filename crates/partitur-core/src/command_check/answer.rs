//! Reading the command checker's reply into an outcome.
//!
//! The reply is output of a model that read untrusted text, so only one clean answer counts: a
//! single JSON object, optionally inside one code fence, whose `verdict` is a known word. Anything
//! else, including a reply that is too long, has text around the object, holds a second value or
//! names a key twice, is [`CheckOutcome::Unreadable`], and the user is then asked. A `reason` that
//! is missing or no text does not spoil the verdict.
use serde::Deserialize;
use serde_json::Value;

use super::outcome::{CheckOutcome, CheckReason, CommandVerdict};

/// The longest reply, in bytes, that is read at all.
const MAX_REPLY_BYTES: usize = 4096;

/// The object the checker answers with. Its derived reader refuses a repeated key.
#[derive(Deserialize)]
struct Answer {
    /// The verdict's word.
    verdict: String,
    /// Why, normally a text.
    reason: Option<Value>,
}

/// Reads the checker's `reply` into a judged verdict with its reason; anything but one clean known
/// verdict is [`CheckOutcome::Unreadable`].
#[must_use]
pub fn read_answer(reply: &str) -> CheckOutcome {
    judged(reply.trim()).unwrap_or(CheckOutcome::Unreadable)
}

/// The verdict `reply` holds, `None` when it is not one clean known verdict.
fn judged(reply: &str) -> Option<CheckOutcome> {
    if reply.len() > MAX_REPLY_BYTES {
        return None;
    }
    // The derived reader also takes an array of the fields.
    let object = Some(unfenced(reply)).filter(|body| body.starts_with('{'))?;
    let answer: Answer = serde_json::from_str(object).ok()?;
    let verdict = match answer.verdict.as_str() {
        "writes" => CommandVerdict::Writes,
        "no_writes" => CommandVerdict::NoWrites,
        "unsure" => CommandVerdict::Unsure,
        _ => return None,
    };
    let reason = match answer.reason {
        Some(Value::String(text)) => text,
        _ => String::new(),
    };
    Some(CheckOutcome::Judged {
        verdict,
        reason: CheckReason::from(reason),
    })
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
