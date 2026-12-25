//! The events a desktop notification can be sent for, and the set of them a user switched on.
//!
//! A [`NotifyEvent`] is one thing that can happen to a session the user may want to hear about,
//! such as a turn finishing or a permission request waiting. Each has a fixed name, the one the
//! `notify` setting lists, and all but the proposal have a `child_` form for the children of an
//! orchestrator. [`NotifyEvents`] is the set a `notify` list names; it holds every event until a
//! setting says otherwise, and an empty list holds none. The former words `done` and `child_done`
//! are still read, as `idle` and `child_idle`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::str::FromStr;

use thiserror::Error;

/// One thing that can happen to a session that a notification can be sent for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum NotifyEvent {
    /// A session gets a permission request that waits for the user.
    Permission,
    /// A session asks the user a question.
    Question,
    /// A session reaches a workflow gate that waits for the user.
    Gate,
    /// A session has an undecided proposal.
    Proposal,
    /// A session's turn starts.
    Running,
    /// A session's turn ended, or it does nothing for another reason.
    Idle,
    /// A session could not be created or broke down.
    Failed,
    /// Partitur's close left a session in a turn.
    Interrupted,
    /// A child of an orchestrator gets a permission request.
    ChildPermission,
    /// A child of an orchestrator asks the user a question.
    ChildQuestion,
    /// A child of an orchestrator reaches a workflow gate.
    ChildGate,
    /// A child of an orchestrator starts a turn.
    ChildRunning,
    /// A child of an orchestrator ended a turn, or it does nothing for another reason.
    ChildIdle,
    /// A child of an orchestrator could not be created or broke down.
    ChildFailed,
    /// Partitur's close left a child of an orchestrator in a turn.
    ChildInterrupted,
}

impl NotifyEvent {
    /// Every event, in the order the documentation lists them.
    pub const ALL: [Self; 15] = [
        Self::Permission,
        Self::Question,
        Self::Gate,
        Self::Proposal,
        Self::Running,
        Self::Idle,
        Self::Failed,
        Self::Interrupted,
        Self::ChildPermission,
        Self::ChildQuestion,
        Self::ChildGate,
        Self::ChildRunning,
        Self::ChildIdle,
        Self::ChildFailed,
        Self::ChildInterrupted,
    ];

    /// The name the `notify` setting lists this event by.
    pub fn name(self) -> &'static str {
        match self {
            Self::Permission => "permission",
            Self::Question => "question",
            Self::Gate => "gate",
            Self::Proposal => "proposal",
            Self::Running => "running",
            Self::Idle => "idle",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
            Self::ChildPermission => "child_permission",
            Self::ChildQuestion => "child_question",
            Self::ChildGate => "child_gate",
            Self::ChildRunning => "child_running",
            Self::ChildIdle => "child_idle",
            Self::ChildFailed => "child_failed",
            Self::ChildInterrupted => "child_interrupted",
        }
    }
}

/// Why a name is not a notification event.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum NotifyEventError {
    /// No event has this name.
    #[error("unknown notification event {0}")]
    Unknown(String),
}

/// The words older settings files list, with the event each is read as now.
const FORMER: [(&str, NotifyEvent); 2] = [
    ("done", NotifyEvent::Idle),
    ("child_done", NotifyEvent::ChildIdle),
];

impl FromStr for NotifyEvent {
    type Err = NotifyEventError;

    /// The event named `name`; the former words `done` and `child_done` are still read, as
    /// [`NotifyEvent::Idle`] and [`NotifyEvent::ChildIdle`].
    fn from_str(name: &str) -> Result<Self, Self::Err> {
        FORMER
            .into_iter()
            .find(|(word, _)| *word == name)
            .map(|(_, event)| event)
            .or_else(|| Self::ALL.into_iter().find(|event| event.name() == name))
            .ok_or_else(|| NotifyEventError::Unknown(name.to_owned()))
    }
}

/// The events a user wants notifications for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifyEvents(BTreeSet<NotifyEvent>);

impl NotifyEvents {
    /// The set the names in `names` make; an empty list is the empty set.
    ///
    /// # Errors
    ///
    /// Returns [`NotifyEventError::Unknown`] for the first name no event has.
    pub fn parse(names: &[String]) -> Result<Self, NotifyEventError> {
        names
            .iter()
            .map(|name| name.parse())
            .collect::<Result<_, _>>()
            .map(Self)
    }

    /// Whether `event` is in the set.
    pub fn contains(&self, event: NotifyEvent) -> bool {
        self.0.contains(&event)
    }

    /// The set without any event.
    pub fn none() -> Self {
        Self(BTreeSet::new())
    }
}

impl Default for NotifyEvents {
    /// Every event.
    fn default() -> Self {
        Self(NotifyEvent::ALL.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn every_name_round_trips() {
        for event in NotifyEvent::ALL {
            assert_eq!(event.name().parse::<NotifyEvent>().unwrap(), event);
        }
        assert_eq!(NotifyEvent::ChildInterrupted.name(), "child_interrupted");
        assert_eq!(NotifyEvent::Permission.name(), "permission");
    }

    #[test]
    fn the_names_are_the_documented_ones() {
        let names: Vec<_> = NotifyEvent::ALL.iter().map(|event| event.name()).collect();
        assert_eq!(
            names,
            [
                "permission",
                "question",
                "gate",
                "proposal",
                "running",
                "idle",
                "failed",
                "interrupted",
                "child_permission",
                "child_question",
                "child_gate",
                "child_running",
                "child_idle",
                "child_failed",
                "child_interrupted",
            ]
        );
    }

    #[test]
    fn child_proposal_is_unknown() {
        assert_eq!(
            "child_proposal".parse::<NotifyEvent>(),
            Err(NotifyEventError::Unknown("child_proposal".into()))
        );
        assert_eq!(
            NotifyEventError::Unknown("x".into()).to_string(),
            "unknown notification event x"
        );
    }

    #[test]
    fn the_default_holds_all_fifteen() {
        assert_eq!(NotifyEvent::ALL.len(), 15);
        let all = NotifyEvents::default();
        for event in NotifyEvent::ALL {
            assert!(all.contains(event), "{event:?}");
        }
    }

    #[test]
    fn an_empty_list_holds_none() {
        for events in [NotifyEvents::parse(&[]).unwrap(), NotifyEvents::none()] {
            for event in NotifyEvent::ALL {
                assert!(!events.contains(event), "{event:?}");
            }
        }
    }

    #[test]
    fn a_list_holds_exactly_its_names_and_reports_the_first_unknown() {
        let events = NotifyEvents::parse(&["idle".into(), "child_idle".into()]).unwrap();
        for event in NotifyEvent::ALL {
            assert_eq!(
                events.contains(event),
                matches!(event, NotifyEvent::Idle | NotifyEvent::ChildIdle),
                "{event:?}"
            );
        }
        assert_eq!(
            NotifyEvents::parse(&["idle".into(), "nope".into(), "also".into()]),
            Err(NotifyEventError::Unknown("nope".into()))
        );
    }

    #[test]
    fn the_former_words_are_read_as_the_merged_events() {
        assert_eq!("done".parse(), Ok(NotifyEvent::Idle));
        assert_eq!("child_done".parse(), Ok(NotifyEvent::ChildIdle));
        let events =
            NotifyEvents::parse(&["done".into(), "idle".into(), "child_done".into()]).unwrap();
        for event in NotifyEvent::ALL {
            assert_eq!(
                events.contains(event),
                matches!(event, NotifyEvent::Idle | NotifyEvent::ChildIdle),
                "{event:?}"
            );
            assert!(!["done", "child_done"].contains(&event.name()), "{event:?}");
        }
    }
}
