//! A project's `settings.toml` on disk: editing it in place, so that only the changed keys
//! are rewritten and the user's comments and formatting survive.

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the file's writer is the first caller")
)]
mod edit;
