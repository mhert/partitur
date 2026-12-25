//! The router modules: one per area, each holding the `impl App` block that routes it.

mod checks;
mod configure;
mod context;
mod draft;
mod env_cards;
mod files;
mod git;
mod hosts;
mod notices;
mod peers;
mod permissions;
mod probes;
mod prompt_drafts;
mod proposal_options;
mod question;
mod reports;
pub(super) mod resume;
mod review;
mod scheduler;
mod settings_dialog;
mod shown;
mod split;
mod titles;
mod tools;
mod transcripts;
mod updates;
mod workflow;
mod workspaces;

pub(super) use prompt_drafts::saved as saved_drafts;
