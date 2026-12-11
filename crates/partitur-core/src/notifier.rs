//! The port through which Partitur raises desktop notifications, and the key that names one.
//!
//! A [`Notice`] is one notification with its [`NoticeKey`]; at most one notice shows for a key,
//! so a newer one replaces the older. A [`Notifier`] shows and withdraws notices and never blocks
//! the caller: platform adapters do their work in the background and report what the user did or
//! what failed as [`NotifierEvent`]s. [`NoNotifier`] shows nothing.

use std::str::FromStr;

use crate::ids::SessionId;

/// What a notice is about, and so which notice it replaces.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum NoticeKey {
    /// A session that waits for the user.
    Session(SessionId),
    /// A newer release of Partitur.
    Update,
}

impl NoticeKey {
    /// The key's text form, `session:<uuid>` or `update`, which survives a round trip through a
    /// platform.
    #[must_use]
    pub fn tag(&self) -> String {
        match self {
            Self::Session(id) => format!("session:{id}"),
            Self::Update => "update".to_owned(),
        }
    }

    /// The key a [`tag`](Self::tag) names, or `None` for any other text.
    #[must_use]
    pub fn from_tag(tag: &str) -> Option<Self> {
        if tag == "update" {
            return Some(Self::Update);
        }
        let id = tag.strip_prefix("session:")?;
        SessionId::from_str(id).ok().map(Self::Session)
    }
}

/// One desktop notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// What the notice is about.
    pub key: NoticeKey,
    /// Its one-line heading.
    pub summary: String,
    /// Its text under the heading.
    pub body: String,
}

/// A command port that shows desktop notifications. Both methods return at once.
pub trait Notifier: Send {
    /// Shows the notice, replacing any notice shown for its key.
    fn show(&mut self, notice: Notice);

    /// Takes away the notice shown for the key, if any.
    fn withdraw(&mut self, key: &NoticeKey);
}

/// A [`Notifier`] that does nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoNotifier;

impl Notifier for NoNotifier {
    fn show(&mut self, _notice: Notice) {}

    fn withdraw(&mut self, _key: &NoticeKey) {}
}

/// What a [`Notifier`] reports later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotifierEvent {
    /// The user clicked the notice for this key.
    Clicked {
        /// What the clicked notice is about.
        key: NoticeKey,
        /// The desktop's permission to bring the window to the front for this click, as text
        /// the core does not read. Present only where the platform gives one, such as a
        /// notification server on Wayland.
        token: Option<String>,
    },
    /// Showing notices failed, with the reason.
    Failed(String),
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]

    use super::*;

    #[test]
    fn tags_round_trip() {
        let key = NoticeKey::Session(SessionId::new());
        assert!(key.tag().starts_with("session:"));
        assert_eq!(NoticeKey::from_tag(&key.tag()), Some(key));
        assert_eq!(NoticeKey::from_tag("session:nope"), None);
        assert_eq!(NoticeKey::Update.tag(), "update");
        assert_eq!(NoticeKey::from_tag("update"), Some(NoticeKey::Update));
        assert_eq!(NoticeKey::from_tag("updates"), None);
    }

    #[test]
    fn no_notifier_does_nothing() {
        let mut n = NoNotifier;
        let ids = [SessionId::new()];
        n.show(Notice {
            key: NoticeKey::Session(ids[0].clone()),
            summary: "s0".to_owned(),
            body: "b0".to_owned(),
        });
        n.withdraw(&NoticeKey::Session(ids[0].clone()));
    }
}
