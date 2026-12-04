//! The queue of writes behind one settings file: one write is in flight at a time, the ones
//! queued meanwhile go out in order, and a write refused because the file changed holds the
//! queue until the user reloads.

use std::collections::VecDeque;

use crate::config_file::{ConfigRequestId, Fingerprint};

/// The write in flight and the ones waiting for it, each of the caller's type `W`.
#[derive(Debug)]
pub(super) struct WriteQueue<W> {
    /// The write in flight and the request that carries it.
    writing: Option<(ConfigRequestId, W)>,
    /// The writes waiting for the one in flight, oldest first.
    queue: VecDeque<W>,
    /// Whether a write was refused because the file changed outside Partitur.
    conflict: bool,
}

impl<W> WriteQueue<W> {
    /// An empty queue with nothing in flight.
    pub(super) fn new() -> Self {
        Self {
            writing: None,
            queue: VecDeque::new(),
            conflict: false,
        }
    }

    /// Queues `waiting` behind everything else.
    pub(super) fn push(&mut self, waiting: W) {
        self.queue.push_back(waiting);
    }

    /// The next write and the fingerprint to write it with, unless a write is in flight, a
    /// conflict waits for a reload or the file is not known (`fingerprint` is `None`).
    pub(super) fn next(&mut self, fingerprint: Option<Fingerprint>) -> Option<(W, Fingerprint)> {
        if self.writing.is_some() || self.conflict {
            return None;
        }
        let fingerprint = fingerprint?;
        self.queue.pop_front().map(|waiting| (waiting, fingerprint))
    }

    /// Records that `waiting` was sent as `request` and is now in flight.
    pub(super) fn sent(&mut self, request: ConfigRequestId, waiting: W) {
        self.writing = Some((request, waiting));
    }

    /// The write in flight, when `request` is the one that carries it, which is then no
    /// longer in flight.
    pub(super) fn answered(&mut self, request: ConfigRequestId) -> Option<W> {
        self.writing
            .take_if(|(writing, _)| *writing == request)
            .map(|(_, waiting)| waiting)
    }

    /// Puts a write refused because the file changed back at the front of the queue and
    /// holds the queue until [`WriteQueue::resolve`].
    pub(super) fn conflicted(&mut self, waiting: W) {
        self.conflict = true;
        self.queue.push_front(waiting);
    }

    /// Whether a write was refused because the file changed.
    pub(super) fn conflict(&self) -> bool {
        self.conflict
    }

    /// Lets the queue go on after a conflict, as the file was read again.
    pub(super) fn resolve(&mut self) {
        self.conflict = false;
    }

    /// Whether no write is in flight.
    pub(super) fn idle(&self) -> bool {
        self.writing.is_none()
    }

    /// The writes from the newest waiting one to the oldest, then the one in flight.
    pub(super) fn newest_first(&self) -> impl Iterator<Item = &W> {
        self.queue
            .iter()
            .rev()
            .chain(self.writing.iter().map(|(_, waiting)| waiting))
    }

    /// The waiting writes, oldest first, without the one in flight.
    pub(super) fn waiting(&self) -> impl Iterator<Item = &W> {
        self.queue.iter()
    }

    /// Every write, waiting or in flight, to change in place.
    pub(super) fn all_mut(&mut self) -> impl Iterator<Item = &mut W> {
        self.queue
            .iter_mut()
            .chain(self.writing.as_mut().map(|(_, waiting)| waiting))
    }

    /// Takes the waiting writes out, leaving none waiting.
    pub(super) fn take_waiting(&mut self) -> VecDeque<W> {
        std::mem::take(&mut self.queue)
    }

    /// Replaces the waiting writes with `queue`.
    pub(super) fn set_waiting(&mut self, queue: VecDeque<W>) {
        self.queue = queue;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const F1: Fingerprint = Fingerprint(1);
    const F2: Fingerprint = Fingerprint(2);

    fn queue_of(items: &[&'static str]) -> WriteQueue<&'static str> {
        let mut queue = WriteQueue::new();
        for item in items {
            queue.push(*item);
        }
        queue
    }

    #[test]
    fn one_write_is_in_flight_at_a_time() {
        let mut queue = queue_of(&["first", "second"]);
        let (first, fingerprint) = queue.next(Some(F1)).unwrap();
        assert_eq!((first, fingerprint), ("first", F1));
        queue.sent(ConfigRequestId(1), first);
        assert!(!queue.idle());
        assert_eq!(queue.next(Some(F2)), None);
        assert_eq!(queue.answered(ConfigRequestId(1)), Some("first"));
        assert!(queue.idle());
        assert_eq!(queue.next(Some(F2)), Some(("second", F2)));
    }

    #[test]
    fn a_conflict_holds_the_queue_until_resolved() {
        let mut queue = queue_of(&["first", "second"]);
        let (first, _) = queue.next(Some(F1)).unwrap();
        queue.sent(ConfigRequestId(1), first);
        let refused = queue.answered(ConfigRequestId(1)).unwrap();
        assert!(!queue.conflict());
        queue.conflicted(refused);
        assert!(queue.conflict());
        assert_eq!(queue.next(Some(F1)), None);
        assert_eq!(queue.waiting().collect::<Vec<_>>(), [&"first", &"second"]);
        queue.resolve();
        assert!(!queue.conflict());
        assert_eq!(queue.next(Some(F1)), Some(("first", F1)));
    }

    #[test]
    fn nothing_goes_out_without_a_fingerprint() {
        let mut queue = queue_of(&["first"]);
        assert_eq!(queue.next(None), None);
        assert_eq!(queue.waiting().count(), 1);
        assert_eq!(queue.next(Some(F1)), Some(("first", F1)));
    }

    #[test]
    fn an_answer_to_another_request_is_not_taken() {
        let mut queue = queue_of(&["first"]);
        queue.sent(ConfigRequestId(1), "in flight");
        assert_eq!(queue.answered(ConfigRequestId(2)), None);
        assert!(!queue.idle());
        assert_eq!(queue.answered(ConfigRequestId(1)), Some("in flight"));
    }

    #[test]
    fn newest_first_ends_with_the_write_in_flight() {
        let mut queue = queue_of(&["a", "b", "c"]);
        let (a, _) = queue.next(Some(F1)).unwrap();
        queue.sent(ConfigRequestId(1), a);
        assert_eq!(queue.newest_first().collect::<Vec<_>>(), [&"c", &"b", &"a"]);
    }

    #[test]
    fn every_write_can_be_changed_and_the_waiting_ones_replaced() {
        let mut queue = queue_of(&["a", "b"]);
        let (a, _) = queue.next(Some(F1)).unwrap();
        queue.sent(ConfigRequestId(1), a);
        assert_eq!(queue.all_mut().count(), 2);
        let taken = queue.take_waiting();
        assert_eq!(taken, ["b"]);
        assert_eq!(queue.waiting().count(), 0);
        queue.set_waiting(VecDeque::from(["x", "y"]));
        assert_eq!(queue.waiting().collect::<Vec<_>>(), [&"x", &"y"]);
    }
}
