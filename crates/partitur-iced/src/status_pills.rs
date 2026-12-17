//! The status pills that follow a breadcrumb, on the Session tab and on the Spec tab: the
//! `orchestrator` kind, the session's status, the mark of a session below it that waits for the
//! user and how many of its children are done. The projects tab's rows use the same mark.

use iced::Element;
use iced::widget::Widget as _;
use iced::widget::text;
use partitur_core::{SessionNode, SessionViewModel, Status, status_over_work};

use crate::app::Message;
use crate::session_view::children::Tally;
use crate::{badge, style, theme};

/// The pill that marks a session with a session below it that waits for the user.
pub(crate) const CHILD_ASKS_YOU: &str = "child asks you";

/// What follows the breadcrumb: the pills (`orchestrator` for an orchestrator, the
/// session's status, outlined while it is idle, and a mark when a session below it waits for the
/// user) and, for a session with children, how many of them are finished: idle, with no
/// background task running.
pub(crate) fn trailing<'a>(
    model: &SessionViewModel<'_>,
) -> impl Iterator<Item = Element<'a, Message>> {
    let progress = (!model.children.is_empty()).then(|| {
        let done = Tally::of(&model.children).finished;
        format!("{done} of {} children done", model.children.len())
    });
    let small = |words: String| text(words).size(theme::SMALL);
    [
        model.orchestrator.then(badge::orchestrator),
        Some(badge::session(
            shown_status(model),
            model.background,
            model.delegated,
            model.awaits_review,
        )),
        model
            .attention
            .then(|| badge::pill(CHILD_ASKS_YOU, |tokens| tokens.asks_you)),
        progress
            .is_some()
            .then(|| small("·".to_owned()).style(style::dim).boxed()),
        progress.map(|progress| small(progress).style(style::muted).boxed()),
    ]
    .into_iter()
    .flatten()
}

/// Where the session stands, as its pill says it: its own status
/// [over the work](status_over_work) of its children, so an idle session shows as running
/// while a child of it is in a turn, like its row in the tree, since the work is not over.
pub(crate) fn shown_status(model: &SessionViewModel<'_>) -> Status {
    status_over_work(model.status, model.children.iter().any(in_turn))
}

/// Whether `child` is in a turn: it runs, or it waits for the user's answer to a
/// permission request (a child proposes nothing, so it waits for nothing else).
pub(crate) fn in_turn(child: &SessionNode) -> bool {
    matches!(child.status, Status::Running | Status::WaitingForYou)
}
