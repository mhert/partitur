//! Brings sessions of other agents into Partitur's own shapes. The module family is pure: it
//! turns text that a caller has read into values, and never touches a file, a process or the
//! clock. [`parse_session`] reads one Claude Code session file (JSON lines) into the metadata,
//! the transcript records of the conversation's active branch and the images it carried. [`skip_reason`] names the sessions that are not imported, [`place`]
//! finds the project, scope and workspace of the others and [`imported_session`] builds the
//! session.

mod claude;
mod placement;
mod plan;

pub use claude::{ClaudeSession, ImportedImage, ParseError, parse_session};
pub use placement::{
    Account, Candidate, FolderFacts, Placement, SkipReason, imported_session, new_project_roots,
    place, skip_reason,
};
pub use plan::{ImportPlan, Planned, Skipped, build_plan, render};
