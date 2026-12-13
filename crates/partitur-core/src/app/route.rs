//! The router modules: one per area, each holding the `impl App` block that routes it.

mod draft;
mod files;
mod git;
mod notices;
mod probes;
mod prompt_drafts;
mod reports;
mod review;
mod settings_dialog;
mod updates;

pub(super) use draft::branch_context;
pub(super) use prompt_drafts::saved as saved_drafts;
