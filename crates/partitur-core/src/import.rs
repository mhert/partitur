//! Brings sessions of other agents into Partitur's own shapes. The module family is pure: it
//! turns text that a caller has read into values, and never touches a file, a process or the
//! clock. [`parse_session`] reads one Claude Code session file (JSON lines) into the metadata,
//! the transcript records of the conversation's active branch and the images it carried.

mod claude;

pub use claude::{ClaudeSession, ImportedImage, ParseError, parse_session};
