//! The strip of an orchestrator's children on the Session tab.

use partitur_core::{SessionNode, Status, background_shown};

/// Where a child stands as its orchestrator's strip counts it: finished, or still at work in
/// one of the other states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChildState {
    /// Its turn is over, seen or not, and no background task of it runs.
    Finished,
    /// It is in a turn, or its background tasks run after one.
    Running,
    /// It waits for the user, for its orchestrator or at a review.
    Waiting,
    /// Partitur closed during its turn.
    Interrupted,
    /// It could not be created or broke down.
    Failed,
}

/// Where `child` stands: finished when its status is `Done` or `Idle` and no background
/// task of it shows, else the state its work is in.
pub(crate) fn child_state(child: &SessionNode) -> ChildState {
    if background_shown(child.status, child.background) {
        return ChildState::Running;
    }
    match child.status {
        Status::Done | Status::Idle => ChildState::Finished,
        Status::Running => ChildState::Running,
        Status::WaitingForYou => ChildState::Waiting,
        Status::Interrupted => ChildState::Interrupted,
        Status::Failed => ChildState::Failed,
    }
}

/// How many children stand in each [`ChildState`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Tally {
    /// The finished children.
    pub(crate) finished: usize,
    /// The running children.
    pub(crate) running: usize,
    /// The waiting children.
    pub(crate) waiting: usize,
    /// The interrupted children.
    pub(crate) interrupted: usize,
    /// The failed children.
    pub(crate) failed: usize,
}

impl Tally {
    /// The tally of `children`.
    pub(crate) fn of(children: &[SessionNode]) -> Self {
        let mut tally = Self::default();
        for child in children {
            *tally.count_mut(child_state(child)) += 1;
        }
        tally
    }

    /// The counts by state, in the order the strip names them.
    pub(crate) fn by_state(&self) -> [(ChildState, usize); 5] {
        [
            (ChildState::Finished, self.finished),
            (ChildState::Running, self.running),
            (ChildState::Waiting, self.waiting),
            (ChildState::Interrupted, self.interrupted),
            (ChildState::Failed, self.failed),
        ]
    }

    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the strip uses it from the next commit")
    )]
    /// The counts as the strip says them, e.g. `51 finished · 1 running`: only the states
    /// that have children, joined by ` · `; empty without children.
    pub(crate) fn summary(&self) -> String {
        self.by_state()
            .into_iter()
            .filter(|(_, count)| *count > 0)
            .map(|(state, count)| format!("{count} {}", word(state)))
            .collect::<Vec<_>>()
            .join(" · ")
    }

    /// The count of `state`, to add to.
    fn count_mut(&mut self, state: ChildState) -> &mut usize {
        match state {
            ChildState::Finished => &mut self.finished,
            ChildState::Running => &mut self.running,
            ChildState::Waiting => &mut self.waiting,
            ChildState::Interrupted => &mut self.interrupted,
            ChildState::Failed => &mut self.failed,
        }
    }
}

/// The word the summary counts `state` with.
pub(crate) fn word(state: ChildState) -> &'static str {
    match state {
        ChildState::Finished => "finished",
        ChildState::Running => "running",
        ChildState::Waiting => "waiting",
        ChildState::Interrupted => "interrupted",
        ChildState::Failed => "failed",
    }
}

#[cfg(test)]
mod tests {
    use partitur_core::{SessionId, SessionNode, Status};

    use super::*;

    /// A child at `status` running `background` tasks, every other fact empty.
    fn node(status: Status, background: usize) -> SessionNode {
        SessionNode {
            id: SessionId::new(),
            title: String::new(),
            status,
            background,
            attention: false,
            delegated: false,
            scope_label: String::new(),
            backend: String::new(),
            orchestrator: false,
            usage: None,
            first_prompt: String::new(),
            skill: None,
            active_at: 0,
            expanded: false,
            children: Vec::new(),
            archived: None,
            step: None,
            review_waiting: false,
            awaits_review: false,
            unread: false,
        }
    }

    #[test]
    fn a_child_is_finished_only_when_its_turn_is_over_and_nothing_runs() {
        assert_eq!(child_state(&node(Status::Done, 0)), ChildState::Finished);
        assert_eq!(child_state(&node(Status::Idle, 0)), ChildState::Finished);
        assert_eq!(child_state(&node(Status::Done, 2)), ChildState::Running);
        assert_eq!(child_state(&node(Status::Idle, 1)), ChildState::Running);
        assert_eq!(child_state(&node(Status::Running, 0)), ChildState::Running);
        assert_eq!(
            child_state(&node(Status::WaitingForYou, 0)),
            ChildState::Waiting
        );
        assert_eq!(
            child_state(&node(Status::Interrupted, 0)),
            ChildState::Interrupted
        );
        assert_eq!(child_state(&node(Status::Failed, 0)), ChildState::Failed);
    }

    #[test]
    fn a_child_that_waits_for_its_orchestrator_or_a_review_is_waiting() {
        let mut delegated = node(Status::WaitingForYou, 0);
        delegated.delegated = true;
        let mut review = node(Status::WaitingForYou, 0);
        review.awaits_review = true;
        assert_eq!(child_state(&delegated), ChildState::Waiting);
        assert_eq!(child_state(&review), ChildState::Waiting);
    }

    #[test]
    fn the_summary_names_only_the_states_that_have_children() {
        let children = [
            node(Status::Idle, 0),
            node(Status::Done, 0),
            node(Status::Running, 0),
        ];
        let tally = Tally::of(&children);
        assert_eq!(
            tally,
            Tally {
                finished: 2,
                running: 1,
                ..Tally::default()
            }
        );
        assert_eq!(tally.summary(), "2 finished · 1 running");
        let all = [
            node(Status::Done, 0),
            node(Status::Running, 0),
            node(Status::WaitingForYou, 0),
            node(Status::Interrupted, 0),
            node(Status::Failed, 0),
        ];
        assert_eq!(
            Tally::of(&all).summary(),
            "1 finished · 1 running · 1 waiting · 1 interrupted · 1 failed"
        );
        assert_eq!(Tally::of(&[]).summary(), "");
    }
}
