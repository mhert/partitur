//! The drawing or picture the last tool call asked to show, until the UI takes it.
//!
//! A `show_svg`, `show_html` or `show_image` call of the selected session queues what it shows
//! for the UI and is answered [`SHOWN`]; a newer one replaces one the UI has not taken yet. A
//! call of any other session queues nothing and is answered [`KEPT`]: what it shows stays in
//! that session's transcript only. [`Drawings::take`] hands the queued one out once. Kept in
//! memory only.

use crate::drawing::{KEPT, SHOWN, ToShow};

/// What is queued for the UI, if anything.
#[derive(Debug, Default)]
pub(super) struct Drawings {
    /// The drawing or picture the UI has not taken yet.
    queued: Option<ToShow>,
}

impl Drawings {
    /// Shows `shown`, which a session asked to show, `selected` telling whether that session
    /// is the selected one: queued, replacing one not taken yet, and answered [`SHOWN`] when it
    /// is; answered [`KEPT`], and nothing queued, when not.
    pub(super) fn show(&mut self, shown: ToShow, selected: bool) -> &'static str {
        if !selected {
            return KEPT;
        }
        self.queued = Some(shown);
        SHOWN
    }

    /// The queued drawing or picture, taken once.
    pub(super) fn take(&mut self) -> Option<ToShow> {
        self.queued.take()
    }
}

#[cfg(test)]
mod tests;
