//! The user's configuration file: which agent backends there are and how each one's adapter
//! is started.
//!
//! The settings dialog, opened with the gear in the toolbar or Ctrl+, (⌘, on macOS), edits this
//! file in place: it changes only the keys the user touches and keeps the comments, the order
//! and the formatting of the rest. The file stays editable by hand, and the dialog reads it
//! again whenever it opens.
//!
//! The file is TOML. Every entry of the `backends` table is one backend, named by its key:
//!
//! ```toml
//! default = "claude-main"            # the backend new sessions run on
//!
//! [backends.claude-main]
//! command = "claude-agent-acp"       # the ACP adapter; a bare name is looked up on PATH
//! env = { CLAUDE_CONFIG_DIR = "~/.claude-main" }
//!
//! [backends.claude-work]
//! command = "claude-agent-acp"
//! args = []                          # the adapter's arguments; none by default
//! env = { CLAUDE_CONFIG_DIR = "~/.claude-work" }
//! thinking = "summarized"            # or "omitted"; summarized by default
//! ```
//!
//! A GitHub Copilot CLI backend is an entry like any other, with `copilot --acp` as its
//! command; each profile keeps its own `COPILOT_HOME`, and Claude and Copilot backends mix in
//! one file:
//!
//! ```toml
//! [backends.copilot-main]
//! command = "copilot"
//! args = ["--acp"]
//! env = { COPILOT_HOME = "~/.copilot-main" }
//!
//! [backends.copilot-work]
//! command = "copilot"
//! args = ["--acp"]
//! env = { COPILOT_HOME = "~/.copilot-work", COPILOT_GITHUB_TOKEN = "…" }
//! ```
//!
//! An opencode backend runs `opencode acp`; its models come from opencode's own configuration:
//!
//! ```toml
//! [backends.opencode]
//! command = "opencode"
//! args = ["acp"]
//! ```
//!
//! A top-level `worktree_path` sets the global default for where new worktrees are created:
//!
//! ```toml
//! worktree_path = "~/worktrees/{repo}/{branch}"
//! ```
//!
//! An unknown `{placeholder}` in it makes the file invalid: Partitur starts on the built-in
//! configuration, and the settings dialog shows the error at the setting, where it can be
//! corrected.
//!
//! A top-level `link_opener` sets the global command a clicked link is opened with; it is
//! split on whitespace and the link is appended as the last argument. Left out, links open
//! with the system's default handler (`open` on macOS, `xdg-open` on Linux); a value without
//! a program makes the file invalid the same way:
//!
//! ```toml
//! link_opener = "firefox -P work"
//! ```
//!
//! A top-level `file_opener` sets the global command a clicked file or folder is opened with;
//! it is split on whitespace, `{path}` and `{line}` in it are replaced by the absolute path and
//! the line the link points at (`1` when it names none), and without them the path is appended
//! as the last argument. Left out, files and folders open with the system's default handler; a
//! value without a program, with another `{placeholder}` or with an unclosed `{` stops the
//! start the same way:
//!
//! ```toml
//! file_opener = "code -g {path}:{line}"
//! ```
//!
//! A top-level `notify` lists the events a desktop notification is sent for, by name; left
//! out, every event notifies, `[]` turns notifications off, and a name no event has makes the
//! file invalid the same way:
//!
//! ```toml
//! notify = ["permission", "question", "gate", "proposal"]
//! ```
//!
//! A top-level `allowed_commands` lists command patterns an orchestrator may run without
//! asking, besides the built-in read-only commands; `*` as the last word matches any remaining
//! words, and a pattern that is not exactly one simple command makes the file invalid:
//!
//! ```toml
//! allowed_commands = ["jira issue move *"]
//! ```
//!
//! A top-level `command_check_model`, `"<backend>/<model>"`, names the model that judges the
//! commands of an orchestrator that no list allows; a value that is not that makes the file
//! invalid:
//!
//! ```toml
//! command_check_model = "claude-main/haiku"
//! ```
//!
//! A top-level `window_frame` from an older version is ignored with a warning; the window
//! always uses Partitur's own frame.
//!
//! A top-level `update_check` switches the check for a newer release on (the default) or off;
//! `false` means Partitur never contacts GitHub. Any other value makes the file invalid too,
//! but the settings dialog only shows that error: it is corrected in the file by hand, and the
//! dialog's Reload reads it again:
//!
//! ```toml
//! update_check = false
//! ```
//!
//! Every entry of the `hosts` table is another computer whose projects the app opens, once the two
//! are paired. A name has 1 to 32 letters, digits, `-`, `_` and `.`. `address` is a name or an IP
//! address, whose port is 7411 when it is left out; `file_opener` is the command this computer
//! opens the host's files with, spelled as the global one:
//!
//! ```toml
//! [hosts.host]
//! address = "host:7411"
//! file_opener = "code --remote ssh-remote+host -g {path}:{line}"
//! ```
//!
//! On such a host, `listen` in the table `serve` is the IP address and port `partitur serve`
//! listens on, unless its command line names others:
//!
//! ```toml
//! [serve]
//! listen = "0.0.0.0:7411"
//! ```
//!
//! The name of a backend must be non-empty and contain no `/` or `\`. `command` is required;
//! `default` may be left out when only one backend is configured. A file without a `backends` table
//! runs the built-in backend, as no file does; an empty one makes the file invalid.
//!
//! Backends are resolved on top of a process environment, such as the login shell's, each
//! one's command looked up on its `PATH` and its `env` winning over it.
//!
//! The work is split in seven parts: `file` holds the format, its loading and validation and
//! the errors; `settings` the global settings layer the file sets; `lookup` where a bare
//! command is looked up; `resolve` the resolution of the backends into adapter
//! configurations; `edit` the editing of the file in place, keeping the user's comments and
//! formatting; `snapshot` what the settings dialog shows of the file and what the app applies
//! of it; and `bundle` the layout of the adapter bundle a release ships. [`config_file`] is the
//! adapter of core's `ConfigFile` port on the file on the local disk.

mod bundle;
pub mod config_file;
pub(crate) mod edit;
mod file;
mod lookup;
mod resolve;
mod settings;
mod snapshot;

pub use bundle::{BundledAdapter, bundled_adapter};
pub use config_file::{ConfigSetup, DiskConfigFile};
pub(crate) use edit::apply_edit;
pub use file::{
    BackendConfig, Config, ConfigError, HostError, HostTable, ServeTable, hosts, listing, parse,
    update_check,
};
pub use lookup::Lookup;
pub(crate) use lookup::process_lookup;
pub(crate) use resolve::command_found;
pub use resolve::expand_home;
pub use resolve::{Launch, launcher, resolution};
pub use settings::global_settings;
pub(crate) use snapshot::snapshot;

#[cfg(test)]
mod tests;
