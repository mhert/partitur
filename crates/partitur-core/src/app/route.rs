//! The router modules: one per area, each holding the `impl App` block that routes it.

mod context;
mod draft;
mod env_cards;
mod files;
mod git;
mod notices;
mod permissions;
mod probes;
mod prompt_drafts;
mod reports;
mod review;
mod scheduler;
mod settings_dialog;
mod split;
mod transcripts;
mod updates;
mod workspaces;

pub(super) use prompt_drafts::saved as saved_drafts;
