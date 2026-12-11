//! The rule that decides whether a notice depends on the window's focus.

/// Whether a notice depends on the window's focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusRule {
    /// Shown only while the window lacks the focus.
    WhenAway,
    /// Shown whatever the focus.
    Always,
}
