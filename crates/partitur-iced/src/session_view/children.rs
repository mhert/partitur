//! The strip of an orchestrator's children on the Session tab.

use iced::widget::Widget as _;
use iced::widget::{Column, Row, Space, button, column, container, row, scrollable, text};
use iced::{Alignment, Border, Element, Length, Theme};
use partitur_core::{SessionNode, SessionViewModel, Status, background_shown};

use super::SessionMessage;
use crate::app::Message;
use crate::ellipsis::keep_start;
use crate::icon::{Icon, icon};
use crate::theme::{Tint, Tokens};
use crate::{badge, style, theme, tokens_label};

/// The most cards of children one line of the strip holds.
pub(crate) const CARDS_PER_LINE: usize = 3;

/// The space between two cards of the strip, side by side and line to line, and between the
/// summary line and the cards.
pub(crate) const CARD_GAP: f32 = 12.0;

/// The height of the bar that shows the children's progress, in logical pixels.
const BAR_HEIGHT: f32 = 4.0;

/// The most lines of cards the strip shows at once; it scrolls through the others.
pub(crate) const CARDS_MAX_LINES: usize = 4;

/// The height of one card: a line of text and the card's padding above and below.
const CARD_HEIGHT: f32 = 34.0;

/// The tallest the area of the cards grows: [`CARDS_MAX_LINES`] lines and the gaps between
/// them.
#[expect(
    clippy::cast_precision_loss,
    reason = "a handful of lines is exact as a float"
)]
const CARDS_MAX_HEIGHT: f32 =
    CARDS_MAX_LINES as f32 * CARD_HEIGHT + (CARDS_MAX_LINES - 1) as f32 * CARD_GAP;

/// The room between the cards and the scrollbar of their area, so the bar never covers a
/// card.
const SCROLLBAR_GAP: f32 = 4.0;

/// The id of the area of the strip's cards.
pub(crate) const CHILDREN_CARDS: &str = "children-cards";

/// The id of the strip's summary line.
pub(crate) const CHILDREN_SUMMARY: &str = "children-summary";

/// What the toggle says while the finished children are shown.
pub(crate) const HIDE_FINISHED: &str = "Hide finished";

/// What the toggle says while the `count` finished children are folded away.
pub(crate) fn show_finished(count: usize) -> String {
    format!("Show finished ({count})")
}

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

/// Where `child` stands: finished when its status is `Idle` and no background task of it
/// shows, else the state its work is in.
pub(crate) fn child_state(child: &SessionNode) -> ChildState {
    if background_shown(child.status, child.background) {
        return ChildState::Running;
    }
    match child.status {
        Status::Idle => ChildState::Finished,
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

/// The strip of the orchestrator `model`'s children: the summary line, then a card for each
/// child still at work and, when `finished_shown`, for each finished one after them.
pub(crate) fn strip<'a>(
    model: &SessionViewModel<'_>,
    finished_shown: bool,
) -> Element<'a, Message> {
    let tally = Tally::of(&model.children);
    // The view model lists the newest child first; the cards come oldest first.
    let (finished, mut cards): (Vec<&SessionNode>, Vec<&SessionNode>) = model
        .children
        .iter()
        .rev()
        .partition(|child| child_state(child) == ChildState::Finished);
    if finished_shown {
        cards.extend(finished);
    }
    let mut strip = column![summary(model, &tally, finished_shown)].spacing(CARD_GAP);
    if !cards.is_empty() {
        strip = strip.push(
            container(scrollable(grid(&cards)).smooth_scroll(false).direction(
                scrollable::Direction::Vertical(
                    scrollable::Scrollbar::default().spacing(SCROLLBAR_GAP),
                ),
            ))
            .id(CHILDREN_CARDS)
            .height(Length::Fit.max(CARDS_MAX_HEIGHT))
            .boxed(),
        );
    }
    strip.boxed()
}

/// The summary line of a strip whose children count as `tally`: the counts and, while any
/// child is finished, the toggle that shows or hides them.
fn summary<'a>(
    model: &SessionViewModel<'_>,
    tally: &Tally,
    finished_shown: bool,
) -> Element<'a, Message> {
    let counts = text(tally.summary())
        .size(theme::SMALL)
        .wrapping(text::Wrapping::None)
        .style(style::muted);
    let mut line = row![container(counts).width(Length::Fill).clip(true)]
        .spacing(10)
        .align_y(Alignment::Center);
    if tally.finished > 0 {
        let (label, chevron) = if finished_shown {
            (HIDE_FINISHED.to_owned(), Icon::ChevronDown)
        } else {
            (show_finished(tally.finished), Icon::ChevronRight)
        };
        let label = row![
            text(label)
                .size(theme::SMALL)
                .wrapping(text::Wrapping::None),
            icon(chevron, |tokens| tokens.text_soft),
        ]
        .spacing(4)
        .align_y(Alignment::Center);
        line = line.push(
            button(label)
                .padding(0)
                .style(style::soft_link_button)
                .on_press(Message::Session(SessionMessage::ToggleFinished(
                    model.id.clone(),
                )))
                .boxed(),
        );
    }
    container(column![bar(tally), line].spacing(6))
        .id(CHILDREN_SUMMARY)
        .width(Length::Fill)
        .boxed()
}

/// The bar of a strip whose children count as `tally`: one segment, found by
/// `children-bar-<state>`, for each state that has children, as wide as its share and in the
/// colour of the state's pill.
fn bar<'a>(tally: &Tally) -> Element<'a, Message> {
    let segments = tally
        .by_state()
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .map(|(state, count)| {
            let pick = tint(state);
            container(Space::new())
                .id(format!("children-bar-{}", word(state)))
                .width(Length::FillPortion(
                    u16::try_from(count).unwrap_or(u16::MAX),
                ))
                .height(BAR_HEIGHT)
                .style(move |theme: &Theme| container::Style {
                    background: Some(pick(theme::tokens(theme)).fg.into()),
                    border: Border::default().rounded(BAR_HEIGHT / 2.0),
                    ..container::Style::default()
                })
                .boxed()
        });
    Row::with_children(segments).spacing(2).boxed()
}

/// The tint of the pill of a child in `state`, whose letters colour its bar segment.
fn tint(state: ChildState) -> fn(&Tokens) -> Tint {
    match state {
        ChildState::Finished => |tokens| tokens.done,
        ChildState::Running => |tokens| tokens.running,
        ChildState::Waiting | ChildState::Interrupted => |tokens| tokens.asks_you,
        ChildState::Failed => |tokens| tokens.failed,
    }
}

/// The `children`'s cards, at most [`CARDS_PER_LINE`] on a line and all of the same width.
fn grid<'a>(children: &[&SessionNode]) -> Element<'a, Message> {
    let per_line = children.len().min(CARDS_PER_LINE);
    let lines = children.chunks(CARDS_PER_LINE).map(|line| {
        let cards = line.iter().map(|child| child_card(child, per_line));
        // A line that is not full keeps the width of its cards: empty room stands in for
        // the missing ones.
        let missing = per_line.saturating_sub(line.len());
        let room = (0..missing).map(|_| Space::new().width(Length::Fill).boxed());
        Row::with_children(cards.chain(room))
            .spacing(CARD_GAP)
            .boxed()
    });
    Column::with_children(lines).spacing(CARD_GAP).boxed()
}

/// The card of `child`, found by `child-<id>`, in a strip with `per_line` cards on a line:
/// the repository it works in, its title, its status and, at the right, how many tokens of
/// its context it has used, once that is known. A click opens the child.
///
/// Everything but the title keeps its one line at its own width; the title takes the room
/// that is left and is cut off at its edge, so a narrow card neither wraps its pill nor
/// pushes its usage out.
fn child_card<'a>(child: &SessionNode, per_line: usize) -> Element<'a, Message> {
    let title = text(keep_start(&child.title, card_title_budget(per_line)))
        .size(theme::SMALL)
        .wrapping(text::Wrapping::None)
        .style(style::muted);
    let mut line = row![
        text(child_name(child).to_owned())
            .font(theme::UI_MEDIUM)
            .wrapping(text::Wrapping::None),
        container(title).width(Length::Fill).clip(true),
    ]
    .spacing(10)
    .align_y(Alignment::Center)
    .push(badge::session(
        child.status,
        child.background,
        child.delegated,
        child.awaits_review,
    ));
    if let Some((used, _)) = child.usage {
        line = line.push(
            text(tokens_label::compact(used))
                .font(theme::MONO)
                .size(theme::SMALL)
                .wrapping(text::Wrapping::None)
                .style(style::muted)
                .boxed(),
        );
    }
    let card = button(line)
        .padding([8, 12])
        .width(Length::Fill)
        .style(style::event_row_button)
        .on_press(crate::app::Message::SelectSession(child.id.clone()));
    container(card)
        .id(format!("child-{}", child.id))
        .width(Length::Fill)
        .boxed()
}

/// The most characters of a child's title its card shows when `per_line` cards share a
/// line: the narrower the card, the less of the title fits beside the rest.
pub(crate) fn card_title_budget(per_line: usize) -> usize {
    match per_line {
        0 | 1 => 60,
        2 => 28,
        _ => 10,
    }
}

/// What a child is called beside its siblings: the repository it works in, which tells
/// them apart, or its title when it works in none.
pub(crate) fn child_name(child: &SessionNode) -> &str {
    if child.scope_label.is_empty() {
        &child.title
    } else {
        &child.scope_label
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
        assert_eq!(child_state(&node(Status::Idle, 0)), ChildState::Finished);
        assert_eq!(child_state(&node(Status::Idle, 1)), ChildState::Running);
        assert_eq!(child_state(&node(Status::Idle, 2)), ChildState::Running);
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
            node(Status::Idle, 0),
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
            node(Status::Idle, 0),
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
