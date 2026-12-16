//! The drawing the last tool call asked to show, until the UI takes it.
//!
//! A `show_svg` or `show_html` call of the selected session queues its drawing for the UI and
//! is answered [`SHOWN`]; a newer one replaces one the UI has not taken yet. A call of any other
//! session queues nothing and is answered [`KEPT`]: its drawing stays in that session's
//! transcript only. [`Drawings::take`] hands the queued drawing out once. Kept in memory only.

use crate::drawing::{Drawing, KEPT, SHOWN};

/// The drawing queued for the UI, if any.
#[derive(Debug, Default)]
pub(super) struct Drawings {
    /// The drawing the UI has not taken yet.
    queued: Option<Drawing>,
}

impl Drawings {
    /// Shows `drawing`, which a session asked to show, `selected` telling whether that session
    /// is the selected one: queued, replacing one not taken yet, and answered [`SHOWN`] when it
    /// is; answered [`KEPT`], and nothing queued, when not.
    pub(super) fn show(&mut self, drawing: Drawing, selected: bool) -> &'static str {
        if !selected {
            return KEPT;
        }
        self.queued = Some(drawing);
        SHOWN
    }

    /// The queued drawing, taken once.
    pub(super) fn take(&mut self) -> Option<Drawing> {
        self.queued.take()
    }
}

#[cfg(test)]
mod tests;
