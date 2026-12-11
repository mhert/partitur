//! The router modules: one per area, each holding the `impl App` block that routes it.

mod notices;
mod probes;
mod prompt_drafts;
mod updates;

pub(super) use prompt_drafts::saved as saved_drafts;
