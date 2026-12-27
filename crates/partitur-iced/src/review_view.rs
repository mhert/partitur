//! The Review tab: the commits a session asked the user to review, and their diff. The
//! toolbar's Review tab (`Ctrl 5`) is disabled for a session that is not reviewed and has no
//! review from before.
//!
//! Under the breadcrumb a header reads `Review N · <from>..<to> · K commits · requested HH:MM`
//! and where the review stands: `waiting` while it is open, else its decision and who made it
//! (`approved by you`). Under it stand the agent's summary, a note when history was rewritten
//! since the last review.
//!
//! Under the summary stands a row of pickers. The first reads `All N commits`, or the commit
//! whose diff alone is shown; its menu lists the commits, oldest first, and `All N commits`,
//! which shows the whole range again. The second reads `N files`; its menu lists the changed
//! files, and a pick scrolls the diff to that file, unfolding it first, and never stays picked.
//! The third, shown once the session has more than one review, reads the review on screen;
//! its menu opens any of them. A click on a picker opens its menu over the diff; a pick, a
//! second click, a click on the diff beside the menu, Escape, Enter, another picker, a new
//! load or leaving the tab closes it. While the commits and the diff load, or failed to, the first two read `Commits` and
//! `Files` and open nothing. Once a review follows a request for changes, the switch between
//! `This round` and `Since last approval` stands at the row's right end.
//!
//! Below that the unified diff takes the whole width of the frame the header stands in. While one commit is picked
//! its whole message leads the diff and scrolls away with it: a row with its short hash and
//! subject, its author and the time it was authored, then a row for each line of its body,
//! unwrapped, and a hairline. The whole range shows no message. The diff itself is in the
//! monospaced font: per file a header with its path and counts, then its hunks, each line with
//! its old and new line numbers on the theme's added or removed background. A large file
//! starts folded behind an `N lines, show` button, and a binary file reads `binary`. Every row
//! of the diff has a fixed height, so the offset of a file is known without measuring, and
//! only the rows in view (with a margin) are built: the rest is empty space of the height it
//! would take. The diff scrolls sideways too, as wide as its widest row, measured once per
//! load, so no line is cut off.
//!
//! The diff's code is coloured by language ([`highlight`]). That takes time on a large diff,
//! so it runs on a thread of its own once the diff has loaded, and again when the desktop
//! changes between light and dark: the diff shows plain until the colours arrive, and an
//! answer for a diff no longer shown is dropped. A folded file is coloured, alone, when it
//! is unfolded. Markers, line
//! numbers, hunk and file headers and the commit's message keep the plain colours.
//!
//! While git reads the commits and the diff the pane says `loading…`; when it fails, it shows
//! the error and a `retry` link. Nothing here waits for git: the core asks it in the
//! background, and the tab loads what it shows when it opens, when another session is
//! selected while it is open, when a new review can be decided, and when the review it shows
//! has no load yet ([`follow`]).
//!
//! While the review is open a bar at the foot approves it (also with Enter, which on this tab
//! approves nothing else, nothing while an older review is shown, and only closes a menu
//! that is open), asks for changes and
//! tells what approving sends. Both buttons are
//! enabled only while the review can be decided, which an archived session or one in a turn
//! cannot. Asking for changes opens the Session tab with `Changes after review: ` before the
//! draft in the prompt box.

mod highlight;

use iced::widget::Widget as _;
use std::ops::Range;
use std::sync::Arc;

use iced::theme::Mode;
use iced::widget::operation::Animation;
use iced::widget::operation::scrollable::{AbsoluteOffset, RelativeOffset};
use iced::widget::text::{Shaping, Wrapping};
use iced::widget::{
    Column, Id, Space, button, column, container, mouse_area, opaque, operation, responsive, row,
    scrollable, span, stack, text,
};
use iced::{Alignment, Color, Element, Length, Padding, Size, Task, alignment};
use partitur_core::{
    AppError, CommitInfo, Decider, Diff, DiffLine, FileDiff, FileStatus, LineKind, PastReview,
    REVIEW_APPROVED, REVIEW_CHANGES_PREFIX, ReviewContent, ReviewDecision, ReviewId, ReviewScope,
    ReviewView, SessionId, SessionViewModel,
};

use self::highlight::Highlights;
use crate::app::{self, Message, State, Tab};
use crate::away::away_notice;
use crate::background::off_loop;
use crate::icon::{Icon, icon};
use crate::{
    badge, branch_controls, breadcrumb, clock, layout, session_view, status_pills, style, theme,
};

/// The id of the diff's scrollable, which a click on a file scrolls.
const DIFF: &str = "review-diff";

/// The id of the column of the diff's rows inside its scrollable.
const DIFF_ROWS: &str = "review-diff-rows";

/// The height of one row of the diff: a hunk header, a line or a binary file's note.
const LINE: f32 = 18.0;

/// The height of a file's header in the diff.
const FILE_HEADER: f32 = 30.0;

/// The height of the row of a folded file's `N lines, show` button.
const FOLD: f32 = 30.0;

/// The space under a picked commit's message, with the hairline that ends it.
const MESSAGE_GAP: f32 = 12.0;

/// The space under each file of the diff.
const FILE_GAP: f32 = 12.0;

/// The width of the commits picker.
const COMMITS_WIDTH: f32 = 300.0;

/// The width of the files picker.
const FILES_WIDTH: f32 = 120.0;

/// The width of the reviews picker.
const PAST_WIDTH: f32 = 250.0;

/// The space between two pickers.
const PICKER_GAP: f32 = 8.0;

/// The width of an open menu, wide enough for a path with its counts.
const MENU_WIDTH: f32 = 520.0;

/// The height an open menu grows to before it scrolls.
const MENU_HEIGHT: f32 = 320.0;

/// The width of a line number column.
const NUMBER_WIDTH: f32 = 44.0;

/// The space between a diff line's numbers and its text.
const ROW_SPACING: f32 = 10.0;

/// The width of one character of the monospaced font at the diff's size (0.6 em).
const CHAR_WIDTH: f32 = 7.2;

/// The characters a file header adds to its path for the counts, at most.
const HEADER_COUNTS: usize = 24;

/// The room a row keeps right of its widest text.
const ROW_SLACK: f32 = 24.0;

/// How far above and below the viewport the diff's rows are built too.
const MARGIN: f32 = 20.0 * LINE;

/// The side of a picker's chevron.
const CHEVRON: f32 = 10.0;

/// How many characters of a commit hash are shown.
const SHORT: usize = 7;

/// What the pane says while git reads the commits and the diff.
const LOADING: &str = "loading…";

/// The note of a review whose range starts at a merge base, since history was rewritten.
const REWRITTEN: &str = "history was rewritten since the last review";

/// A menu of the row of pickers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    /// The commits of the review, and all of them.
    Commits,
    /// The changed files.
    Files,
    /// The session's reviews.
    Past,
}

/// What the Review tab remembers between frames: the menu that is open, how far the diff is
/// scrolled down, as its scrollable last reported it, and the width of the widest row of the
/// loaded diff, measured once per load. It also holds the colours of the diff's code: the run
/// of the highlighter last started, and its answer once that arrived.
#[derive(Debug, Default)]
pub(crate) struct ReviewState {
    /// The picker's menu that is open.
    menu: Option<Menu>,
    /// How far the diff is scrolled down.
    top: f32,
    /// The diff `widest` was measured for.
    measured: Option<Arc<Diff>>,
    /// The width the widest row of `measured` needs.
    widest: f32,
    /// What the highlighter colours in the current run: the diff, whether in the dark theme,
    /// and which of its files it was asked for so far.
    wanted: Option<(Arc<Diff>, bool, Vec<bool>)>,
    /// The number of that run, one per diff and theme; an answer with another number is out
    /// of date.
    run: u64,
    /// The colours of the diff's code that answers of this run brought so far.
    highlights: Option<Arc<Highlights>>,
}

/// An interaction on the Review tab.
#[derive(Debug, Clone, PartialEq)]
pub enum ReviewMessage {
    /// This menu is to open, or to close when it is the open one.
    Menu(Menu),
    /// The shown review is to be shown in this scope.
    Scope(ReviewScope),
    /// This review of the session is to be shown, in its own range.
    Past(ReviewId),
    /// The folded file of this index is to be unfolded.
    Expand(usize),
    /// The diff is to scroll to the file of this index, unfolding it first.
    ScrollToFile(usize),
    /// The failed load is to be tried again.
    Retry,
    /// The open review is approved.
    Approve,
    /// The user asks for changes to the open review.
    RequestChanges,
    /// The diff was scrolled this far down.
    Scrolled(f32),
    /// The highlighter's run of this number coloured some files of the diff.
    Highlighted {
        /// The number of the run that answers.
        run: u64,
        /// The colours it found.
        highlights: Arc<Highlights>,
    },
}

/// What [`follow`] compares: the tab shown, the selected session and the review that can be
/// decided, before a message.
pub(crate) struct Followed {
    tab: Tab,
    session: Option<SessionId>,
    approvable: Option<ReviewId>,
    away: bool,
}

impl Followed {
    /// What `state` shows now. Cheap enough to take before every message.
    pub(crate) fn of(state: &State) -> Self {
        Self {
            tab: state.tab,
            session: state.app.current_session(),
            approvable: state.app.approvable_review(),
            away: state.app.away_host().is_some(),
        }
    }
}

/// Loads the open review, else the latest, of the selected session while the Review tab
/// shows, when that changed since `before`: the tab opened, another session was selected, or
/// a review that was not can now be decided, as a new one once its turn ended. It also loads
/// when the review the tab shows has no load yet, as when a first review opened, or the
/// history holding it finished loading, while the tab showed. A session without a review yet
/// loads nothing; any other failure shows in the error bar. Each such load closes the open menu. Then a diff that arrived since is
/// measured and its code coloured ([`colour`]); the tasks that scroll the diff back to its
/// start and that colour it are returned.
pub(crate) fn follow(state: &mut State, before: &Followed) -> Task<Message> {
    if state.tab != Tab::Review {
        state.review.menu = None;
        return Task::none();
    }
    let now = Followed::of(state);
    let moved = now.tab != before.tab || now.session != before.session;
    let decidable = now.approvable.is_some() && now.approvable != before.approvable;
    // What was asked when the connection was lost failed with it.
    let back = before.away
        && state
            .app
            .review_view()
            .is_some_and(|model| !matches!(model.content, ReviewContent::Loaded { .. }));
    // Git cannot be asked while the session's host is away; the tab says so.
    if !now.away && (moved || decidable || back || state.app.review_needs_load()) {
        // What the open menu listed is no longer what the tab shows.
        state.review.menu = None;
        match state.app.show_review(None, ReviewScope::Round) {
            Ok(()) | Err(AppError::NoReview(_)) => {}
            Err(error) => {
                app::report(&mut state.error, Err::<(), _>(error));
            }
        }
    }
    let measured = measure(state);
    Task::batch([measured, colour(state)])
}

/// Has the code of the loaded diff coloured on a thread of its own (`review-highlight`), and
/// returns the task that resolves with [`ReviewMessage::Highlighted`]. A diff or a theme
/// that is not the one coloured before starts a new run, without the colours of the last;
/// until its answer the diff shows plain. Each call asks only for the files that are
/// unfolded and were not asked for in this run, so unfolding a file colours that file and
/// leaves the others' colours alone. A thread that could not start leaves its files plain.
fn colour(state: &mut State) -> Task<Message> {
    let Some(model) = state.app.review_view() else {
        return Task::none();
    };
    let ReviewContent::Loaded {
        diff, collapsed, ..
    } = model.content
    else {
        return Task::none();
    };
    let dark = state.mode != Mode::Light;
    let review = &mut state.review;
    let same = review
        .wanted
        .as_ref()
        .is_some_and(|(wanted, was_dark, _)| Arc::ptr_eq(wanted, &diff) && *was_dark == dark);
    if !same {
        review.highlights = None;
        review.run += 1;
        review.wanted = Some((Arc::clone(&diff), dark, vec![false; diff.files.len()]));
    }
    let Some((_, _, asked)) = review.wanted.as_mut() else {
        return Task::none();
    };
    // What this call leaves out: a file that is folded or was asked for before.
    let skipped: Vec<bool> = asked
        .iter()
        .enumerate()
        .map(|(index, asked)| *asked || collapsed.get(index).copied().unwrap_or(false))
        .collect();
    if skipped.iter().all(|skipped| *skipped) {
        return Task::none();
    }
    for (asked, skipped) in asked.iter_mut().zip(&skipped) {
        *asked |= !skipped;
    }
    let run = review.run;
    Task::future(off_loop("review-highlight", move || {
        highlight::highlight(&diff, &skipped, dark)
    }))
    .and_then(move |highlights| {
        Task::done(Message::Review(ReviewMessage::Highlighted {
            run,
            highlights: Arc::new(highlights),
        }))
    })
}

/// Colours the files asked for in the run last started, at once: what the tasks of
/// [`colour`] do, for tests, whose tasks never run.
#[cfg(test)]
pub(crate) fn settle_colours(state: &mut State) {
    let Some((diff, dark, asked)) = state.review.wanted.clone() else {
        return;
    };
    let skipped: Vec<bool> = asked.iter().map(|asked| !asked).collect();
    let highlights = Arc::new(highlight::highlight(&diff, &skipped, dark));
    let run = state.review.run;
    let _task = app::update(
        state,
        Message::Review(ReviewMessage::Highlighted { run, highlights }),
    );
}

/// Measures the widest row of the loaded diff once it is not the one measured before, and
/// puts the view at its start; returns the task that scrolls the diff there.
fn measure(state: &mut State) -> Task<Message> {
    let Some(model) = state.app.review_view() else {
        return Task::none();
    };
    let ReviewContent::Loaded { commits, diff, .. } = model.content else {
        return Task::none();
    };
    let review = &mut state.review;
    if review
        .measured
        .as_ref()
        .is_some_and(|measured| Arc::ptr_eq(measured, &diff))
    {
        return Task::none();
    }
    review.widest = widest(&diff, picked_commit(&commits, &model.scope));
    review.measured = Some(diff);
    review.top = 0.0;
    operation::scrollable::snap_to(Id::new(DIFF), RelativeOffset::START, Animation::Instant)
}

/// The width the widest row of `diff` under `message` needs: a file's header, a hunk's header,
/// a line with its two line numbers, or a row of the message.
fn widest(diff: &Diff, message: Option<&CommitInfo>) -> f32 {
    let numbers = 2.0 * (NUMBER_WIDTH + ROW_SPACING);
    let widest = diff
        .files
        .iter()
        .flat_map(|file| {
            let header = as_f32(file_path(file).chars().count() + HEADER_COUNTS) * CHAR_WIDTH;
            let hunks = file.hunks.iter().flat_map(move |hunk| {
                let lines = hunk
                    .lines
                    .iter()
                    .map(move |line| numbers + as_f32(shown_len(line)) * CHAR_WIDTH);
                std::iter::once(as_f32(hunk.header.chars().count()) * CHAR_WIDTH).chain(lines)
            });
            std::iter::once(header).chain(hunks)
        })
        .fold(0.0, f32::max);
    let message = message
        .into_iter()
        .flat_map(|commit| {
            let header = message_title(commit).chars().count()
                + message_byline(commit).chars().count()
                + HEADER_COUNTS;
            std::iter::once(header).chain(commit.body.lines().map(|line| line.chars().count()))
        })
        .map(|characters| as_f32(characters) * CHAR_WIDTH)
        .fold(0.0, f32::max);
    widest.max(message) + ROW_SLACK
}

/// Applies `message` to `state`; what the core refuses shows in the error bar. Every message
/// but a scroll of the diff and the highlighter's answer closes the open menu, and
/// [`ReviewMessage::Menu`] then opens its menu unless that was the open one. The
/// highlighter's answer is kept only when it is of the current run, and adds its files'
/// colours to those already known.
pub(crate) fn update(state: &mut State, message: ReviewMessage) -> Task<Message> {
    let open = match message {
        ReviewMessage::Scrolled(_) | ReviewMessage::Highlighted { .. } => state.review.menu,
        _ => state.review.menu.take(),
    };
    match message {
        ReviewMessage::Menu(menu) => {
            if open != Some(menu) {
                state.review.menu = Some(menu);
            }
            Task::none()
        }
        ReviewMessage::Scope(scope) => {
            let shown = state.app.review_view().map(|model| model.review.id);
            show(state, shown, scope)
        }
        ReviewMessage::Past(review) => show(state, Some(review), ReviewScope::Round),
        ReviewMessage::Expand(index) => {
            state.app.expand_review_file(index);
            Task::none()
        }
        ReviewMessage::ScrollToFile(index) => scroll_to_file(state, index),
        ReviewMessage::Retry => {
            app::report(&mut state.error, state.app.retry_review());
            Task::none()
        }
        ReviewMessage::Approve => press_enter(state),
        ReviewMessage::RequestChanges => {
            if state.app.approvable_review().is_none() {
                return Task::none();
            }
            session_view::prefill_prompt(state, REVIEW_CHANGES_PREFIX)
        }
        ReviewMessage::Scrolled(top) => {
            state.review.top = top;
            Task::none()
        }
        ReviewMessage::Highlighted { run, highlights } => {
            if run == state.review.run {
                match state.review.highlights.as_mut() {
                    Some(known) => Arc::make_mut(known).merge(&highlights),
                    None => state.review.highlights = Some(highlights),
                }
            }
            Task::none()
        }
    }
}

/// Whether one of the Review tab's menus is open, which then takes Escape.
pub(crate) fn menu_open(state: &State) -> bool {
    state.review.menu.is_some()
}

/// What Escape does on the Review tab: it closes the open menu.
pub(crate) fn press_escape(state: &mut State) -> Task<Message> {
    state.review.menu = None;
    Task::none()
}

/// What Enter does on the Review tab when no widget took the key: it approves the open review
/// when the tab shows it and it can be decided, then shows the transcript's end; otherwise
/// nothing, as while an older review is shown read-only. While a menu is open it only closes
/// the menu.
pub(crate) fn press_enter(state: &mut State) -> Task<Message> {
    if state.review.menu.take().is_some() {
        return Task::none();
    }
    let Some(approvable) = state.app.approvable_review() else {
        return Task::none();
    };
    let shown = state
        .app
        .review_view()
        .is_some_and(|model| model.open && model.review.id == approvable);
    let Some(session) = state.app.current_session().filter(|_| shown) else {
        return Task::none();
    };
    if app::report(&mut state.error, state.app.approve_review(session)).is_none() {
        return Task::none();
    }
    session_view::to_the_end(&mut state.session)
}

/// Shows `review` (the open one, else the latest, for `None`) in `scope`.
fn show(state: &mut State, review: Option<ReviewId>, scope: ReviewScope) -> Task<Message> {
    app::report(&mut state.error, state.app.show_review(review, scope));
    Task::none()
}

/// Unfolds file `index` of the loaded diff when it is folded, and scrolls the diff to it.
fn scroll_to_file(state: &mut State, index: usize) -> Task<Message> {
    let Some(model) = state.app.review_view() else {
        return Task::none();
    };
    let ReviewContent::Loaded {
        commits,
        diff,
        collapsed,
    } = &model.content
    else {
        return Task::none();
    };
    if collapsed.get(index) == Some(&true) {
        state.app.expand_review_file(index);
    }
    let lead = message_height(picked_commit(commits, &model.scope));
    let y = file_offset(&diff.files, collapsed, index, lead);
    state.review.top = y;
    operation::scrollable::scroll_to(
        Id::new(DIFF),
        AbsoluteOffset { x: 0.0, y },
        Animation::Instant,
    )
}

/// Where file `index` of `files`, folded as `collapsed` says, starts in the diff, under a
/// message `lead` high.
fn file_offset(files: &[FileDiff], collapsed: &[bool], index: usize, lead: f32) -> f32 {
    let above: f32 = files
        .iter()
        .zip(collapsed)
        .take(index)
        .map(|(file, folded)| file_height(file, *folded))
        .sum();
    lead + above
}

/// How many rows the message of `commit` takes: one for its subject, one per line of its body.
fn message_rows(commit: &CommitInfo) -> usize {
    1 + commit.body.lines().count()
}

/// The height the diff gives the message of `commit`, the space under it included; nothing
/// without a commit.
fn message_height(commit: Option<&CommitInfo>) -> f32 {
    commit.map_or(0.0, |commit| {
        LINE * as_f32(message_rows(commit)) + MESSAGE_GAP
    })
}

/// The first part of a message's first row: the commit's short hash and its subject.
fn message_title(commit: &CommitInfo) -> String {
    commit_label(commit)
}

/// The second part of a message's first row: the author and when the commit was authored.
fn message_byline(commit: &CommitInfo) -> String {
    format!("{} · {}", commit.author, clock::local_time(commit.time))
}

/// The message of `commit`, as tall as [`message_height`] says: its hash and subject with
/// the author and time, a row per line of its body, and the hairline that ends it.
fn message_block<'a>(commit: &CommitInfo) -> Element<'a, Message> {
    let title = row![
        text(message_title(commit))
            .size(theme::SMALL)
            .font(theme::UI_SEMIBOLD)
            .wrapping(Wrapping::None),
        text(message_byline(commit))
            .size(theme::SMALL)
            .style(style::muted)
            .wrapping(Wrapping::None),
    ]
    .spacing(12)
    .align_y(Alignment::Center);
    let mut block = Column::<Element<'_, Message>>::new().push(fixed(title));
    for line in commit.body.lines() {
        block = block.push(fixed(
            text(line.to_owned())
                .size(theme::SMALL)
                .style(style::soft)
                .wrapping(Wrapping::None),
        ));
    }
    block
        .push(
            container(style::hairline(|tokens| tokens.border_soft))
                .height(MESSAGE_GAP)
                .align_y(Alignment::Center)
                .boxed(),
        )
        .boxed()
}

/// The height the diff gives `file`, `folded` or not, the space under it included.
fn file_height(file: &FileDiff, folded: bool) -> f32 {
    let body = if file.binary {
        LINE
    } else if folded {
        FOLD
    } else {
        LINE * as_f32(body_rows(file))
    };
    FILE_HEADER + body + FILE_GAP
}

/// How many rows the hunks of `file` take unfolded: a header and the lines of each.
fn body_rows(file: &FileDiff) -> usize {
    file.hunks.iter().map(|hunk| hunk.lines.len() + 1).sum()
}

/// `count` as a float, exact for every count a diff reaches (below 2^24).
#[expect(
    clippy::cast_precision_loss,
    reason = "row and character counts stay far below 2^24"
)]
fn as_f32(count: usize) -> f32 {
    count as f32
}

/// The row at `y` of a run of rows of the diff's height that starts at 0, 0 above it.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is floored, non-negative and far below usize::MAX"
)]
fn row_at(y: f32) -> usize {
    if y <= 0.0 {
        0
    } else {
        (y / LINE).floor() as usize
    }
}

/// The Review tab of the session `session`, showing `model` with the diff in view as `review`
/// remembers it, or, while the session's host is not connected and no diff was read, that. The
/// bar's buttons are enabled when the review is `approvable`, as the core
/// tells it.
pub(crate) fn view<'a>(
    session: &SessionViewModel<'_>,
    model: &ReviewView,
    approvable: bool,
    review: &ReviewState,
) -> Element<'a, Message> {
    let mut page = column![breadcrumb::breadcrumb(
        &session.breadcrumb,
        status_pills::trailing(session)
    )];
    if let Some(archived) = session.archived {
        page = page.push(layout::archived_banner(&session.id, archived));
    }
    page = page.push(layout::framed(heading(model), Padding::ZERO.top(16).bottom(12)).boxed());
    page = page.push(style::hairline(|tokens| tokens.border_soft));
    let top = match &model.content {
        ReviewContent::Loaded { .. } => 0.0,
        ReviewContent::Loading | ReviewContent::Failed(_) => 12.0,
    };
    let shown = match (&session.away, &model.content) {
        (Some(host), ReviewContent::Loading | ReviewContent::Failed(_)) => away_notice(host),
        _ => pane(&model.content, &model.scope, review),
    };
    let body: Element<'a, Message> = layout::framed(shown, Padding::ZERO.top(top))
        .height(Length::Fill)
        .boxed();
    page = page.push(match review.menu.and_then(|menu| menu_panel(model, menu)) {
        Some(menu) => stack![body, menu].boxed(),
        None => body,
    });
    if model.open {
        page = page.push(bar(approvable));
    }
    page.boxed()
}

/// The header, the summary, the note on rewritten history and the row of pickers.
fn heading<'a>(model: &ReviewView) -> Element<'a, Message> {
    let review = &model.review;
    let commits = match &model.content {
        ReviewContent::Loaded { commits, .. } => match commits.len() {
            1 => " · 1 commit".to_owned(),
            count => format!(" · {count} commits"),
        },
        ReviewContent::Loading | ReviewContent::Failed(_) => String::new(),
    };
    let header = format!(
        "Review {} · {}..{}{commits} · requested {} · {}",
        model.number,
        short(&review.from),
        short(&review.to),
        clock::local_time(review.requested_at),
        standing(model.open, model.decision),
    );
    let mut heading = Column::<Element<'_, Message>>::new().spacing(8).push(
        text(header)
            .size(theme::SMALL)
            .font(theme::UI_MEDIUM)
            .boxed(),
    );
    heading = heading.push(text(review.summary.clone()).style(style::soft).boxed());
    if review.rewritten {
        heading = heading.push(
            text(REWRITTEN)
                .size(theme::SMALL)
                .style(style::ink(|tokens| tokens.asks_you.fg))
                .boxed(),
        );
    }
    heading.push(pickers(model)).boxed()
}

/// The row of pickers: commits, files and, with more than one, the session's reviews, then
/// the scope switch at the right end once "since the last approval" differs from the round.
fn pickers<'a>(model: &ReviewView) -> Element<'a, Message> {
    let (commits, files) = match &model.content {
        ReviewContent::Loaded { commits, diff, .. } => {
            let label = match picked_commit(commits, &model.scope) {
                Some(commit) => commit_label(commit),
                None if matches!(model.scope, ReviewScope::Commit(_)) => "Commits".to_owned(),
                None => all_commits(commits.len()),
            };
            (Some(label), Some(file_count(diff.files.len())))
        }
        ReviewContent::Loading | ReviewContent::Failed(_) => (None, None),
    };
    let mut pickers = row![
        picker(
            "review-commits",
            commits.clone().unwrap_or_else(|| "Commits".to_owned()),
            COMMITS_WIDTH,
            commits.map(|_| Menu::Commits),
        ),
        picker(
            "review-files",
            files.clone().unwrap_or_else(|| "Files".to_owned()),
            FILES_WIDTH,
            files.map(|_| Menu::Files),
        ),
    ]
    .spacing(PICKER_GAP)
    .align_y(Alignment::Center);
    let shown = model.past.iter().find(|past| past.id == model.review.id);
    if let Some(shown) = shown.filter(|_| model.past.len() > 1) {
        pickers = pickers.push(picker(
            "review-past",
            past_label(shown),
            PAST_WIDTH,
            Some(Menu::Past),
        ));
    }
    pickers = pickers.push(Space::new().width(Length::Fill).boxed());
    if model.offers_since_approval {
        let since = model.scope == ReviewScope::SinceApproval;
        pickers = pickers.push(branch_controls::switch(
            &[
                (false, "This round", false),
                (true, "Since last approval", false),
            ],
            since,
            |since| {
                Id::new(if since {
                    "review-since"
                } else {
                    "review-round"
                })
            },
            Some(|since| {
                Message::Review(ReviewMessage::Scope(if since {
                    ReviewScope::SinceApproval
                } else {
                    ReviewScope::Round
                }))
            }),
        ));
    }
    pickers.boxed()
}

/// A picker, found by `id`: `label`, cut off at `width`, and a chevron; a click opens `menu`,
/// and nothing while there is none to open.
fn picker<'a>(
    id: &'static str,
    label: String,
    width: f32,
    menu: Option<Menu>,
) -> Element<'a, Message> {
    let label = container(text(label).size(theme::SMALL).wrapping(Wrapping::None))
        .width(Length::Fill)
        .clip(true);
    let chevron = icon(Icon::ChevronDown, |tokens| tokens.muted)
        .width(CHEVRON)
        .height(CHEVRON);
    container(
        button(row![label, chevron].spacing(6).align_y(Alignment::Center))
            .width(width)
            .padding(branch_controls::PICKER_PADDING)
            .style(style::outlined_button)
            .on_press_maybe(menu.map(|menu| Message::Review(ReviewMessage::Menu(menu)))),
    )
    .id(id)
    .boxed()
}

/// The open `menu` over the diff, under its picker: its entries in a card that scrolls once
/// it is taller than [`MENU_HEIGHT`], over a layer that closes the menu on a click beside it.
/// `None` when the menu has nothing to list, as the commits while they load.
fn menu_panel<'a>(model: &ReviewView, menu: Menu) -> Option<Element<'a, Message>> {
    let entries = entries(model, menu);
    if entries.is_empty() {
        return None;
    }
    let offset = match menu {
        Menu::Commits => 0.0,
        Menu::Files => COMMITS_WIDTH + PICKER_GAP,
        Menu::Past => COMMITS_WIDTH + FILES_WIDTH + 2.0 * PICKER_GAP,
    };
    let mut list = Column::<Element<'_, Message>>::new().spacing(2);
    for (label, selected, message) in entries {
        let style = if selected {
            style::selected_row_button
        } else {
            style::row_button
        };
        list = list.push(
            button(text(label).size(theme::SMALL).wrapping(Wrapping::None))
                .width(Length::Fill)
                .padding([4, 8])
                .style(style)
                .on_press(Message::Review(message))
                .boxed(),
        );
    }
    let card = container(scrollable(list).smooth_scroll(false))
        .width(MENU_WIDTH)
        .height(Length::Fit.max(MENU_HEIGHT))
        .padding(4)
        .clip(true)
        .style(style::card);
    let beside = mouse_area(Space::new().width(Length::Fill).height(Length::Fill))
        .on_press(Message::Review(ReviewMessage::Menu(menu)));
    let placed = layout::framed(
        row![Space::new().width(offset), opaque(card)],
        Padding::ZERO.top(2),
    );
    Some(stack![beside, placed].boxed())
}

/// The entries of `menu`: each one's label, whether it is the one shown, and what a pick
/// sends.
fn entries(model: &ReviewView, menu: Menu) -> Vec<(String, bool, ReviewMessage)> {
    let loaded = match &model.content {
        ReviewContent::Loaded { commits, diff, .. } => Some((commits, diff)),
        ReviewContent::Loading | ReviewContent::Failed(_) => None,
    };
    match (menu, loaded) {
        (Menu::Commits, Some((commits, _))) => {
            let all = !matches!(model.scope, ReviewScope::Commit(_));
            let picked = picked_commit(commits, &model.scope);
            std::iter::once((
                all_commits(commits.len()),
                all,
                ReviewMessage::Scope(ReviewScope::Round),
            ))
            .chain(commits.iter().map(|commit| {
                (
                    commit_label(commit),
                    picked.is_some_and(|picked| picked.sha == commit.sha),
                    ReviewMessage::Scope(ReviewScope::Commit(commit.sha.clone())),
                )
            }))
            .collect()
        }
        (Menu::Files, Some((_, diff))) => diff
            .files
            .iter()
            .enumerate()
            .map(|(index, file)| {
                let label = format!(
                    "{} {}  +{} −{}",
                    status_letter(file.status),
                    file_path(file),
                    file.added,
                    file.removed
                );
                (label, false, ReviewMessage::ScrollToFile(index))
            })
            .collect(),
        (Menu::Past, _) => model
            .past
            .iter()
            .map(|past| {
                (
                    past_label(past),
                    past.id == model.review.id,
                    ReviewMessage::Past(past.id.clone()),
                )
            })
            .collect(),
        (Menu::Commits | Menu::Files, None) => Vec::new(),
    }
}

/// The commit of `commits` whose diff alone `scope` shows: none for a range, and none when
/// no commit has that hash, as after a new review loaded.
fn picked_commit<'c>(commits: &'c [CommitInfo], scope: &ReviewScope) -> Option<&'c CommitInfo> {
    let ReviewScope::Commit(sha) = scope else {
        return None;
    };
    commits.iter().find(|commit| commit.sha == *sha)
}

/// What the commits picker reads for the whole range of `count` commits.
fn all_commits(count: usize) -> String {
    match count {
        1 => "All 1 commit".to_owned(),
        count => format!("All {count} commits"),
    }
}

/// What the files picker reads for `count` changed files.
fn file_count(count: usize) -> String {
    match count {
        1 => "1 file".to_owned(),
        count => format!("{count} files"),
    }
}

/// A commit in the picker and its menu: its short hash and its subject.
fn commit_label(commit: &CommitInfo) -> String {
    format!("{} {}", short(&commit.sha), commit.subject)
}

/// A review in the picker and its menu: its number, its range and where it stands.
fn past_label(past: &PastReview) -> String {
    format!(
        "Review {} · {}..{} · {}",
        past.number,
        short(&past.from),
        short(&past.to),
        standing(past.decision.is_none(), past.decision)
    )
}

/// Where a review stands: `waiting` while `open`, else its `decision` and who made it.
/// `closed` is what a review reads that is neither open nor decided in the history: one whose
/// close was never recorded, as when the store failed to write it.
fn standing(open: bool, decision: Option<(ReviewDecision, Decider)>) -> String {
    let Some((decision, decider)) = decision else {
        return if open { "waiting" } else { "closed" }.to_owned();
    };
    let by = match decider {
        Decider::User => "you",
        Decider::Orchestrator => "orchestrator",
    };
    match decision {
        ReviewDecision::Approved => format!("approved by {by}"),
        ReviewDecision::Changes => format!("changes requested by {by}"),
        ReviewDecision::Superseded => "superseded".to_owned(),
    }
}

/// The first characters of the commit hash `sha`.
fn short(sha: &str) -> String {
    sha.chars().take(SHORT).collect()
}

/// The letter that tells how a file changed.
fn status_letter(status: FileStatus) -> &'static str {
    match status {
        FileStatus::Added => "A",
        FileStatus::Modified => "M",
        FileStatus::Deleted => "D",
        FileStatus::Renamed => "R",
    }
}

/// A file's path, with the path it had before for a renamed one.
fn file_path(file: &FileDiff) -> String {
    match &file.old_path {
        Some(old) => format!("{old} → {}", file.path),
        None => file.path.clone(),
    }
}

/// The body: `loading…`, the error with a retry link, or the diff (see [`diff_rows`]).
fn pane<'a>(
    content: &ReviewContent,
    scope: &ReviewScope,
    review: &ReviewState,
) -> Element<'a, Message> {
    match content {
        ReviewContent::Loading => text(LOADING).style(style::muted).boxed(),
        ReviewContent::Failed(error) => column![
            text(error.clone()).style(style::ink(|tokens| tokens.failed.fg)),
            button(text("retry").size(theme::SMALL))
                .padding(0)
                .style(style::link_button)
                .on_press(Message::Review(ReviewMessage::Retry)),
        ]
        .spacing(8)
        .boxed(),
        ReviewContent::Loaded {
            commits,
            diff,
            collapsed,
        } => {
            let message = picked_commit(commits, scope).cloned();
            let (diff, collapsed) = (Arc::clone(diff), collapsed.clone());
            let (top, widest) = (review.top, review.widest);
            let highlights = review.highlights.clone();
            // The pane's size is known only at layout: it decides which rows are in view and
            // how wide they are.
            responsive(move |size| {
                diff_rows(
                    message.as_ref(),
                    &diff,
                    &collapsed,
                    highlights.as_deref(),
                    top,
                    widest,
                    size,
                )
            })
            .boxed()
        }
    }
}

/// The diff's scrollable in a pane of `size`, scrolled `top` down: the `message` of a picked
/// commit, then the rows of `diff` (folded as `collapsed` says, its code coloured as
/// `highlights` say once they are known), of both what is in view with
/// a margin above and below, the space of the rest left empty, as wide as the pane or the
/// `widest` row, whichever is wider.
fn diff_rows<'a>(
    message: Option<&CommitInfo>,
    diff: &Diff,
    collapsed: &[bool],
    highlights: Option<&Highlights>,
    top: f32,
    widest: f32,
    size: Size,
) -> Element<'a, Message> {
    let folded = |index: usize| collapsed.get(index).copied().unwrap_or(false);
    let lead = message_height(message);
    let files: f32 = diff
        .files
        .iter()
        .enumerate()
        .map(|(index, file)| file_height(file, folded(index)))
        .sum();
    let total = lead + files;
    // A diff that got shorter may leave the last offset reported past its end.
    let top = top.min((total - size.height).max(0.0));
    let (from, to) = (top - MARGIN, top + size.height + MARGIN);
    let mut rows = Column::<Element<'_, Message>>::new();
    let mut skipped = 0.0;
    let mut y = lead;
    match message {
        Some(commit) if lead >= from => rows = rows.push(message_block(commit)),
        Some(_) | None => skipped = lead,
    }
    for (index, file) in diff.files.iter().enumerate() {
        let file_height = file_height(file, folded(index));
        if y + file_height < from || y > to {
            skipped += file_height;
        } else {
            rows = rows
                .push(Space::new().height(std::mem::take(&mut skipped)).boxed())
                .push(file_section(
                    index,
                    file,
                    folded(index),
                    highlights,
                    from - y,
                    to - y,
                ));
        }
        y += file_height;
    }
    rows = rows.push(Space::new().height(skipped).boxed());
    scrollable(
        container(rows)
            .id(Id::new(DIFF_ROWS))
            .width(content_width(widest, size.width)),
    )
    .smooth_scroll(false)
    .direction(scrollable::Direction::Both {
        vertical: scrollable::Scrollbar::default(),
        horizontal: scrollable::Scrollbar::default(),
    })
    .id(Id::new(DIFF))
    .width(Length::Fill)
    .height(Length::Fill)
    .on_scroll(|viewport| {
        Message::Review(ReviewMessage::Scrolled(
            viewport.viewport.absolute_offset().y,
        ))
    })
    .boxed()
}

/// How wide the diff's rows are in a pane `available` wide: the whole pane, or the `widest`
/// row where that is wider, so the diff scrolls sideways rather than
/// cutting it off.
fn content_width(widest: f32, available: f32) -> f32 {
    widest.max(available)
}

/// One file of the diff, as tall as [`file_height`] says: its header, then its hunks, the
/// button that unfolds it while it is `folded`, or `binary`. Of its hunks only the rows
/// between `from` and `to`, measured from the file's top, are built, their code coloured as
/// `highlights` say.
fn file_section<'a>(
    index: usize,
    file: &FileDiff,
    folded: bool,
    highlights: Option<&Highlights>,
    from: f32,
    to: f32,
) -> Element<'a, Message> {
    let header = container(
        row![
            text(file_path(file))
                .size(theme::SMALL)
                .font(theme::MONO)
                .wrapping(Wrapping::None),
            text(format!("+{} −{}", file.added, file.removed))
                .size(theme::SMALL)
                .font(theme::MONO)
                .style(style::muted),
        ]
        .spacing(12),
    )
    .height(FILE_HEADER)
    .align_y(Alignment::Center);
    let mut section = Column::<Element<'_, Message>>::new().push(header.boxed());
    if file.binary {
        section = section.push(fixed(text("binary").size(theme::SMALL).style(style::muted)));
    } else if folded {
        let lines = file.added + file.removed;
        section = section.push(
            container(
                button(text(format!("{lines} lines, show")).size(theme::SMALL))
                    .padding([4, 8])
                    .style(style::outlined_button)
                    .on_press(Message::Review(ReviewMessage::Expand(index))),
            )
            .height(FOLD)
            .align_y(Alignment::Center)
            .boxed(),
        );
    } else {
        let total = body_rows(file);
        let first = row_at(from - FILE_HEADER).min(total);
        let last = (row_at(to - FILE_HEADER) + 1).clamp(first, total);
        section = section.push(Space::new().height(LINE * as_f32(first)).boxed());
        let mut start = 0;
        for (hunk_index, hunk) in file.hunks.iter().enumerate() {
            let size = hunk.lines.len() + 1;
            if start >= last {
                break;
            }
            if start + size > first {
                if start >= first {
                    section = section.push(fixed(
                        text(hunk.header.clone())
                            .size(theme::SMALL)
                            .font(theme::MONO)
                            .style(style::muted)
                            .wrapping(Wrapping::None),
                    ));
                }
                let skip = first.saturating_sub(start + 1);
                let take = last.saturating_sub(start + 1).saturating_sub(skip);
                for (line_index, line) in hunk.lines.iter().enumerate().skip(skip).take(take) {
                    let spans =
                        highlights.map_or(&[][..], |all| all.line(index, hunk_index, line_index));
                    section = section.push(diff_line(line, spans));
                }
            }
            start += size;
        }
        section = section.push(Space::new().height(LINE * as_f32(total - last)).boxed());
    }
    section.push(Space::new().height(FILE_GAP).boxed()).boxed()
}

/// `content` in a row of the diff's fixed height.
fn fixed<'a>(content: impl iced::widget::Widget<Message> + 'a) -> Element<'a, Message> {
    container(content)
        .height(LINE)
        .width(Length::Fill)
        .align_y(Alignment::Center)
        .boxed()
}

/// One line of a hunk: its old and new line numbers and its text after its marker, on the
/// background of its kind. Its code is coloured as `spans` say; a line without spans is
/// plain text.
fn diff_line<'a>(line: &DiffLine, spans: &[(Range<usize>, Color)]) -> Element<'a, Message> {
    let number = |number: Option<u32>| {
        text(number.map(|number| number.to_string()).unwrap_or_default())
            .size(theme::SMALL)
            .font(theme::MONO)
            .style(style::soft)
            .width(NUMBER_WIDTH)
            .align_x(alignment::Horizontal::Right)
            .wrapping(Wrapping::None)
    };
    let content: Element<'a, Message> = if spans.is_empty() {
        // Shaped as rich text is, so a line looks the same before and after its colours.
        text(shown_text(line))
            .size(theme::SMALL)
            .font(theme::MONO)
            .shaping(Shaping::Advanced)
            .wrapping(Wrapping::None)
            .boxed()
    } else {
        let parts = line_parts(line, spans)
            .into_iter()
            .map(|(part, color)| span(part).color_maybe(color))
            .collect::<Vec<_>>();
        text::Rich::<'a, (), Message>::with_spans(parts)
            .size(theme::SMALL)
            .font(theme::MONO)
            .wrapping(Wrapping::None)
            .boxed()
    };
    container(
        row![number(line.old), number(line.new), content]
            .spacing(ROW_SPACING)
            .align_y(Alignment::Center),
    )
    .height(LINE)
    .width(Length::Fill)
    .align_y(Alignment::Center)
    .style(style::diff_line(line.kind))
    .boxed()
}

/// How many characters [`shown_text`] has for `line`, counted without building it.
fn shown_len(line: &DiffLine) -> usize {
    let tabs = line.text.chars().filter(|c| *c == '\t').count();
    2 + line.text.chars().count() + 3 * tabs
}

/// The text a diff line shows: its marker, then its text with each tab as four spaces.
fn shown_text(line: &DiffLine) -> String {
    format!("{} {}", marker(line.kind), highlight::code(line))
}

/// The marker a line of `kind` starts with.
fn marker(kind: LineKind) -> char {
    match kind {
        LineKind::Context => ' ',
        LineKind::Added => '+',
        LineKind::Removed => '-',
    }
}

/// What [`shown_text`] shows of `line`, cut into parts by `spans`: the marker, then the code,
/// each stretch of a span with its colour and what lies between without one. A span that
/// does not fit the code is left out.
fn line_parts(line: &DiffLine, spans: &[(Range<usize>, Color)]) -> Vec<(String, Option<Color>)> {
    let code = highlight::code(line);
    let mut parts = vec![(format!("{} ", marker(line.kind)), None)];
    let mut at = 0;
    for (range, color) in spans {
        let (Some(plain), Some(coloured)) = (code.get(at..range.start), code.get(range.clone()))
        else {
            continue;
        };
        if !plain.is_empty() {
            parts.push((plain.to_owned(), None));
        }
        parts.push((coloured.to_owned(), Some(*color)));
        at = range.end;
    }
    if let Some(rest) = code.get(at..).filter(|rest| !rest.is_empty()) {
        parts.push((rest.to_owned(), None));
    }
    parts
}

/// The bar under the open review: approve (also with Enter) and ask for changes, both
/// enabled when the review is `approvable`, and what approving sends.
fn bar<'a>(approvable: bool) -> Element<'a, Message> {
    let approve = button(
        row![
            text("Approve").size(theme::SMALL),
            badge::key_cap_on_primary("Enter"),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .padding([6, 12])
    .style(style::primary_button)
    .on_press_maybe(approvable.then_some(Message::Review(ReviewMessage::Approve)));
    let changes = button(text("Request changes").size(theme::SMALL))
        .padding([6, 12])
        .style(style::outlined_button)
        .on_press_maybe(approvable.then_some(Message::Review(ReviewMessage::RequestChanges)));
    let hint = container(
        text(format!("approving sends \"{REVIEW_APPROVED}\""))
            .size(theme::SMALL)
            .style(style::muted),
    )
    .width(Length::Fill)
    .padding(Padding::ZERO.left(6));
    let bar = row![approve, changes, hint]
        .spacing(10)
        .align_y(Alignment::Center);
    let bar = layout::framed(bar, Padding::ZERO.top(12).bottom(12))
        .style(style::fill(|tokens| tokens.panel));
    column![style::hairline(|tokens| tokens.border), bar].boxed()
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use std::path::Path;

    use crate::test_support::simulator;
    use iced::keyboard::{Key, Modifiers, key};
    use iced::widget::text_editor;
    use partitur_core::testing::Call;
    use partitur_core::{
        Approval, BranchChoice, ChildChoice, CommitInfo, Decider, Diff, DiffLine, FileDiff,
        FileStatus, Hunk, LineKind, PartiturTool, PromptContent, ProposalId, ProposedChild,
        REVIEW_APPROVED, RepositoryId, ReviewContent, ReviewDecision, ReviewMode, TranscriptRecord,
    };

    use super::*;
    use crate::app::{
        BareKey, Tab, tab_enabled, tab_shortcut, update as apply_one, view as window,
    };
    use crate::test_support::{
        HEAD, Orchestrated, START, attach, composer_of, end_turn, feed, plain, reviewed,
        settle_files, settle_git, shown, shown_composer,
    };

    fn apply(state: &mut State, messages: impl IntoIterator<Item = Message>) {
        for message in messages {
            let _task = apply_one(state, message);
        }
    }

    fn commit(sha: &str, subject: &str) -> CommitInfo {
        CommitInfo {
            sha: sha.to_owned(),
            subject: subject.to_owned(),
            body: String::new(),
            author: "Ada".to_owned(),
            time: 0,
        }
    }

    fn line(kind: LineKind, old: Option<u32>, new: Option<u32>, text: &str) -> DiffLine {
        DiffLine {
            kind,
            old,
            new,
            text: text.to_owned(),
        }
    }

    fn file(path: &str, status: FileStatus, lines: Vec<DiffLine>) -> FileDiff {
        let added = lines.iter().filter(|l| l.kind == LineKind::Added).count();
        let removed = lines.iter().filter(|l| l.kind == LineKind::Removed).count();
        FileDiff {
            path: path.to_owned(),
            old_path: None,
            status,
            binary: false,
            hunks: vec![Hunk {
                header: "@@ -120,2 +120,2 @@".to_owned(),
                lines,
            }],
            added,
            removed,
        }
    }

    /// The diff of the review: `cli.rs` changed, `retry.rs` added.
    fn diff() -> Diff {
        Diff {
            files: vec![
                file(
                    "crates/git/src/cli.rs",
                    FileStatus::Modified,
                    vec![
                        line(LineKind::Context, Some(120), Some(120), "let x = run();"),
                        line(LineKind::Added, None, Some(121), "retry(x);"),
                        line(LineKind::Removed, Some(121), None, "old(x);"),
                    ],
                ),
                file(
                    "crates/git/src/retry.rs",
                    FileStatus::Added,
                    vec![line(LineKind::Added, None, Some(1), "pub fn retry() {}")],
                ),
            ],
        }
    }

    /// Answers the load of the review from `from` with two commits and [`diff`].
    fn answer(fixture: &mut Orchestrated, from: &str, to: &str, diff: Diff) {
        let folder = fixture.child_folder.clone();
        fixture.git.set_log(
            &folder,
            from,
            to,
            vec![
                commit("c3d4e5f6", "feat: add the retry loop"),
                commit(to, "fix: count the attempts"),
            ],
        );
        fixture.git.set_diff(&folder, Some(from), to, diff);
        let _task = settle_git(&mut fixture.state, &fixture.git);
    }

    /// Starts a second child of the orchestrator, in `web`, reviewed after each unit from
    /// [`START`] and running its first turn; returns it and its folder.
    fn web_child(fixture: &mut Orchestrated) -> (SessionId, std::path::PathBuf) {
        let folder = fixture.child_folder.parent().unwrap().join("web");
        fixture.git.set_head(&folder, START);
        let web = RepositoryId::try_from("web").unwrap();
        let id = ProposalId::new();
        let orchestrator = fixture.orchestrator.clone();
        let proposed = TranscriptRecord::ChildrenProposed {
            id: id.clone(),
            children: vec![ProposedChild {
                suggested: partitur_core::Suggested::default(),
                repository: web.clone(),
                prompt: "Add the page".into(),
                title: "Web page".into(),
                title_source: partitur_core::TitleSource::Given,
                base: None,
            }],
        };
        feed(&mut fixture.state, &orchestrator, proposed);
        let choice = ChildChoice {
            repository: web,
            prompt: "Add the page".into(),
            title: "Web page".into(),
            auto_allow: false,
            review: ReviewMode::EachUnit,
            branch: BranchChoice::default(),
            backend: fixture.state.app.default_backend().clone(),
            model: None,
            effort: None,
            suggested: partitur_core::Suggested::default(),
            picked: partitur_core::Picked::default(),
        };
        let Approval::Started(started) = fixture
            .state
            .app
            .approve_proposal(orchestrator, id, vec![choice])
            .unwrap()
        else {
            panic!("a checked-out child starts at once");
        };
        let child = started.first().cloned().unwrap();
        attach(&mut fixture.state, &fixture.backend, &child, "b-web");
        settle_files(&mut fixture.state, &fixture.files);
        let _task = settle_git(&mut fixture.state, &fixture.git);
        (child, folder)
    }

    /// Lets `child`, working in `folder`, ask for a review of [`START`]`..head`.
    fn request_review(fixture: &mut Orchestrated, child: &SessionId, folder: &Path, head: &str) {
        fixture.git.set_head(folder, head);
        fixture.git.set_merge_base(folder, START, "HEAD", START);
        crate::test_support::deliver_tool(
            &mut fixture.state,
            child.clone(),
            PartiturTool::RequestReview {
                summary: "Added the page.".into(),
            },
        );
        let _task = settle_git(&mut fixture.state, &fixture.git);
    }

    /// The reviewed child on the Review tab, its commits and diff loaded.
    fn on_the_tab() -> Orchestrated {
        let mut fixture = reviewed();
        apply(&mut fixture.state, [Message::SelectTab(Tab::Review)]);
        answer(&mut fixture, START, HEAD, diff());
        fixture
    }

    #[test]
    fn review_tab_is_disabled_without_reviews() {
        let mut fixture = plain();
        fixture.state.tab = Tab::Session;

        assert!(!tab_enabled(&fixture.state, Tab::Review));
        let mut ui = simulator(window(&fixture.state));
        ui.click("Review").unwrap();
        assert_eq!(ui.into_messages().count(), 0);
        apply(&mut fixture.state, [Message::SelectTab(Tab::Review)]);
        assert_eq!(fixture.state.tab, Tab::Session);
        apply(&mut fixture.state, [Message::Key(BareKey::Tab)]);
        assert_eq!(fixture.state.tab, Tab::Env);
        apply(&mut fixture.state, [Message::Key(BareKey::Tab)]);
        assert_eq!(fixture.state.tab, Tab::Projects);

        let fixture = reviewed();
        assert!(tab_enabled(&fixture.state, Tab::Review));
    }

    #[test]
    fn ctrl_5_selects_the_review_tab() {
        let press = |character: &str, code| {
            tab_shortcut(
                &Key::Character(character.into()),
                key::Physical::Code(code),
                Modifiers::COMMAND,
            )
        };
        assert_eq!(press("5", key::Code::Digit5), Some(Tab::Review));
        assert_eq!(press("(", key::Code::Digit5), Some(Tab::Review));
        assert_eq!(press("6", key::Code::Digit6), None);

        let mut fixture = reviewed();
        apply(&mut fixture.state, [Message::SelectTab(Tab::Review)]);
        assert_eq!(fixture.state.tab, Tab::Review);
        apply(&mut fixture.state, [Message::Key(BareKey::Tab)]);
        assert_eq!(fixture.state.tab, Tab::Projects);
    }

    #[test]
    fn the_tab_shows_commits_files_and_diff() {
        let mut fixture = reviewed();
        apply(&mut fixture.state, [Message::SelectTab(Tab::Review)]);
        let mut ui = simulator(window(&fixture.state));
        assert_eq!(shown(&mut ui, "loading…"), 1);
        drop(ui);

        answer(&mut fixture, START, HEAD, diff());
        let model = fixture.state.app.review_view().unwrap();
        let requested = crate::clock::local_time(model.review.requested_at);
        let mut ui = simulator(window(&fixture.state));
        let header =
            format!("Review 1 · a1b2c3d..e4f5a6b · 2 commits · requested {requested} · waiting");
        assert_eq!(shown(&mut ui, &header), 1);
        assert_eq!(shown(&mut ui, "Added the retry loop."), 1);
        assert_eq!(shown(&mut ui, "All 2 commits"), 1);
        assert_eq!(shown(&mut ui, "2 files"), 1);
        // The lists are menus now, closed until their picker is clicked.
        assert_eq!(shown(&mut ui, "c3d4e5f feat: add the retry loop"), 0);
        assert_eq!(shown(&mut ui, "A crates/git/src/retry.rs  +1 −0"), 0);
        // One review has no other review to open.
        assert!(ui.find(Id::new("review-past")).is_err());
        assert_eq!(shown(&mut ui, "crates/git/src/cli.rs"), 1);
        assert_eq!(shown(&mut ui, "+1 −1"), 1);
        assert_eq!(shown(&mut ui, "+1 −0"), 1);
        assert_eq!(shown(&mut ui, "@@ -120,2 +120,2 @@"), 2);
        assert_eq!(shown(&mut ui, "  let x = run();"), 1);
        assert_eq!(shown(&mut ui, "+ retry(x);"), 1);
        assert_eq!(shown(&mut ui, "- old(x);"), 1);
        assert_eq!(shown(&mut ui, "120"), 2);
        assert_eq!(shown(&mut ui, "Approve"), 1);
        assert_eq!(shown(&mut ui, "Request changes"), 1);
        assert_eq!(
            shown(&mut ui, "approving sends \"Review approved. Continue.\""),
            1
        );
        assert_eq!(
            shown(&mut ui, "history was rewritten since the last review"),
            0
        );
        // One review has nothing to switch to, and no change request came before it.
        assert_eq!(shown(&mut ui, "This round"), 0);

        ui.click("All 2 commits").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(
            messages,
            [Message::Review(ReviewMessage::Menu(Menu::Commits))]
        );
        apply(&mut fixture.state, messages);
        let mut ui = simulator(window(&fixture.state));
        assert_eq!(shown(&mut ui, "All 2 commits"), 2);
        assert_eq!(shown(&mut ui, "e4f5a6b fix: count the attempts"), 1);
        ui.click("c3d4e5f feat: add the retry loop").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(
            messages,
            [Message::Review(ReviewMessage::Scope(ReviewScope::Commit(
                "c3d4e5f6".into()
            )))]
        );
        apply(&mut fixture.state, messages);
        // A pick closes the menu.
        assert_eq!(fixture.state.review.menu, None);
        let folder = fixture.child_folder.clone();
        fixture
            .git
            .set_diff(&folder, Some("c3d4e5f6^"), "c3d4e5f6", diff());
        let _task = settle_git(&mut fixture.state, &fixture.git);
        let model = fixture.state.app.review_view().unwrap();
        assert_eq!(model.scope, ReviewScope::Commit("c3d4e5f6".into()));
        let mut ui = simulator(window(&fixture.state));
        assert_eq!(shown(&mut ui, "c3d4e5f feat: add the retry loop"), 2);
        assert_eq!(shown(&mut ui, "All 2 commits"), 0);
        ui.click("c3d4e5f feat: add the retry loop").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        apply(&mut fixture.state, messages);
        let mut ui = simulator(window(&fixture.state));
        ui.click("All 2 commits").unwrap();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [Message::Review(ReviewMessage::Scope(ReviewScope::Round))]
        );
    }

    #[test]
    fn the_files_menu_jumps_to_a_file() {
        let mut fixture = on_the_tab();
        let mut ui = simulator(window(&fixture.state));
        ui.click("2 files").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        apply(&mut fixture.state, messages);
        assert_eq!(fixture.state.review.menu, Some(Menu::Files));

        let mut ui = simulator(window(&fixture.state));
        assert_eq!(shown(&mut ui, "M crates/git/src/cli.rs  +1 −1"), 1);
        ui.click("A crates/git/src/retry.rs  +1 −0").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(messages, [Message::Review(ReviewMessage::ScrollToFile(1))]);
        apply(&mut fixture.state, messages);

        assert_eq!(fixture.state.review.menu, None);
        assert!((fixture.state.review.top - 114.0).abs() < f32::EPSILON);
        let mut ui = simulator(window(&fixture.state));
        // The closed picker never shows a file as picked.
        assert_eq!(shown(&mut ui, "2 files"), 1);
        assert_eq!(shown(&mut ui, "A crates/git/src/retry.rs  +1 −0"), 0);
    }

    #[test]
    fn a_menu_closes_on_a_second_click_on_escape_and_when_another_opens() {
        let mut fixture = on_the_tab();
        let open = |menu| Message::Review(ReviewMessage::Menu(menu));
        apply(&mut fixture.state, [open(Menu::Commits)]);
        assert_eq!(fixture.state.review.menu, Some(Menu::Commits));
        apply(&mut fixture.state, [open(Menu::Files)]);
        assert_eq!(fixture.state.review.menu, Some(Menu::Files));
        // Scrolling the diff under it leaves it open.
        apply(
            &mut fixture.state,
            [Message::Review(ReviewMessage::Scrolled(0.0))],
        );
        assert_eq!(fixture.state.review.menu, Some(Menu::Files));
        apply(&mut fixture.state, [open(Menu::Files)]);
        assert_eq!(fixture.state.review.menu, None);

        apply(
            &mut fixture.state,
            [open(Menu::Commits), Message::Key(BareKey::Escape)],
        );
        assert_eq!(fixture.state.review.menu, None);
        assert!(fixture.state.app.review_view().unwrap().open);
        // Enter closes an open menu and approves nothing.
        apply(
            &mut fixture.state,
            [open(Menu::Commits), Message::Key(BareKey::Enter)],
        );
        assert_eq!(fixture.state.review.menu, None);
        assert!(fixture.state.app.review_view().unwrap().open);

        // Leaving the tab closes it too.
        apply(
            &mut fixture.state,
            [
                open(Menu::Commits),
                Message::SelectTab(Tab::Session),
                Message::SelectTab(Tab::Review),
            ],
        );
        assert_eq!(fixture.state.review.menu, None);
    }

    #[test]
    fn picked_commit_is_found_only_in_the_loaded_commits() {
        let commits = [commit("c3d4e5f6a7b8", "feat: add the retry loop")];
        let picked = |scope| picked_commit(&commits, &scope);
        assert_eq!(
            picked(ReviewScope::Commit("c3d4e5f6a7b8".into())),
            commits.first()
        );
        assert_eq!(picked(ReviewScope::Commit("gone".into())), None);
        assert_eq!(picked(ReviewScope::Round), None);
        assert_eq!(picked(ReviewScope::SinceApproval), None);
    }

    #[test]
    fn a_commit_gone_from_the_range_leaves_the_picker_unpicked() {
        let mut fixture = on_the_tab();
        apply(
            &mut fixture.state,
            [Message::Review(ReviewMessage::Scope(ReviewScope::Commit(
                "gone".into(),
            )))],
        );
        let folder = fixture.child_folder.clone();
        fixture.git.set_diff(&folder, Some("gone^"), "gone", diff());
        let _task = settle_git(&mut fixture.state, &fixture.git);

        let mut ui = simulator(window(&fixture.state));
        assert_eq!(shown(&mut ui, "Commits"), 1);
        assert_eq!(shown(&mut ui, "All 2 commits"), 0);
        assert_eq!(shown(&mut ui, "crates/git/src/cli.rs"), 1);
        // No commit is picked, so no message leads the diff.
        assert_eq!(
            shown(&mut ui, &format!("Ada · {}", crate::clock::local_time(0))),
            0
        );
    }

    #[test]
    fn the_pickers_wait_for_the_load() {
        let mut fixture = reviewed();
        apply(&mut fixture.state, [Message::SelectTab(Tab::Review)]);
        let mut ui = simulator(window(&fixture.state));
        assert_eq!(shown(&mut ui, "Commits"), 1);
        assert_eq!(shown(&mut ui, "Files"), 1);
        ui.click("Commits").unwrap();
        ui.click("Files").unwrap();
        assert_eq!(ui.into_messages().count(), 0);
    }

    #[test]
    fn one_commit_and_one_file_read_in_the_singular() {
        assert_eq!(all_commits(1), "All 1 commit");
        assert_eq!(all_commits(3), "All 3 commits");
        assert_eq!(file_count(1), "1 file");
        assert_eq!(file_count(8), "8 files");
    }

    #[test]
    fn a_failed_load_offers_a_retry() {
        let mut fixture = reviewed();
        apply(&mut fixture.state, [Message::SelectTab(Tab::Review)]);
        fixture.git.fail_next(
            partitur_core::testing::GitOp::Log,
            fixture.child_folder.clone(),
        );
        let _task = settle_git(&mut fixture.state, &fixture.git);
        assert!(matches!(
            fixture.state.app.review_view().unwrap().content,
            ReviewContent::Failed(_)
        ));
        let mut ui = simulator(window(&fixture.state));
        ui.click("retry").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(messages, [Message::Review(ReviewMessage::Retry)]);
        apply(&mut fixture.state, messages);
        answer(&mut fixture, START, HEAD, diff());
        assert!(matches!(
            fixture.state.app.review_view().unwrap().content,
            ReviewContent::Loaded { .. }
        ));
    }

    #[test]
    fn enter_on_the_review_tab_approves_the_review() {
        let mut fixture = on_the_tab();
        let child = fixture.child.clone();

        let mut ui = simulator(window(&fixture.state));
        ui.click("Approve").unwrap();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [Message::Review(ReviewMessage::Approve)]
        );
        apply(&mut fixture.state, [Message::Key(BareKey::Enter)]);

        let model = fixture.state.app.review_view().unwrap();
        assert_eq!(
            model.decision,
            Some((ReviewDecision::Approved, Decider::User))
        );
        assert_eq!(fixture.state.tab, Tab::Review);
        let prompts: Vec<Call> = fixture
            .backend
            .calls()
            .into_iter()
            .filter(|call| matches!(call, Call::Prompt { session, .. } if *session == child))
            .collect();
        assert_eq!(
            prompts.last(),
            Some(&Call::Prompt {
                session: child,
                content: vec![PromptContent::Text(REVIEW_APPROVED.into())],
            })
        );
        let mut ui = simulator(window(&fixture.state));
        assert_eq!(shown(&mut ui, "Approve"), 0);
        let requested = crate::clock::local_time(model.review.requested_at);
        let header = format!(
            "Review 1 · a1b2c3d..e4f5a6b · 2 commits · requested {requested} · approved by you"
        );
        assert_eq!(shown(&mut ui, &header), 1);

        // A review that cannot be decided now, as in a turn or in an archived session, leaves
        // both buttons disabled.
        let fixture = on_the_tab();
        let session = fixture.state.app.session_view().unwrap();
        let model = fixture.state.app.review_view().unwrap();
        let mut ui = simulator(view(&session, &model, false, &fixture.state.review));
        ui.click("Approve").unwrap();
        ui.click("Request changes").unwrap();
        assert_eq!(ui.into_messages().count(), 0);
    }

    #[test]
    fn enter_approves_only_the_review_on_screen() {
        let mut fixture = on_the_tab();
        let child = fixture.child.clone();
        let folder = fixture.child_folder.clone();
        fixture
            .state
            .app
            .submit_prompt("Changes after review: rename it")
            .unwrap();
        let next = "0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c";
        fixture.git.set_head(&folder, next);
        fixture.git.set_merge_base(&folder, HEAD, "HEAD", HEAD);
        crate::test_support::deliver_tool(
            &mut fixture.state,
            child.clone(),
            PartiturTool::RequestReview {
                summary: "Renamed it.".into(),
            },
        );
        let _task = settle_git(&mut fixture.state, &fixture.git);
        end_turn(&mut fixture.state, &child);
        let open = fixture.state.app.approvable_review().unwrap();
        let first = fixture
            .state
            .app
            .review_view()
            .unwrap()
            .past
            .last()
            .unwrap()
            .id
            .clone();
        apply(
            &mut fixture.state,
            [Message::Review(ReviewMessage::Past(first.clone()))],
        );
        let prompts = |fixture: &Orchestrated| {
            fixture
                .backend
                .calls()
                .into_iter()
                .filter(|call| matches!(call, Call::Prompt { session, .. } if *session == child))
                .count()
        };
        let sent = prompts(&fixture);

        apply(&mut fixture.state, [Message::Key(BareKey::Enter)]);

        assert_eq!(prompts(&fixture), sent);
        assert_eq!(fixture.state.app.approvable_review(), Some(open));
        let model = fixture.state.app.review_view().unwrap();
        assert_eq!((model.review.id, model.open), (first, false));
    }

    #[test]
    fn g_opens_the_review_tab_of_a_session_waiting_at_a_review() {
        let mut fixture = reviewed();
        let child = fixture.child.clone();
        apply(
            &mut fixture.state,
            [Message::SelectSession(fixture.orchestrator.clone())],
        );
        assert_eq!(fixture.state.tab, Tab::Session);

        apply(&mut fixture.state, [Message::Key(BareKey::G)]);

        assert_eq!(fixture.state.tab, Tab::Review);
        assert_eq!(fixture.state.app.current_session(), Some(child));
        // The tab loads the review it opened on.
        answer(&mut fixture, START, HEAD, diff());
        assert!(matches!(
            fixture.state.app.review_view().unwrap().content,
            ReviewContent::Loaded { .. }
        ));
    }

    #[test]
    fn the_tab_follows_a_session_selected_while_it_shows() {
        let mut fixture = reviewed();
        let child = fixture.child.clone();
        let (web, folder) = web_child(&mut fixture);
        request_review(&mut fixture, &web, &folder, HEAD);
        end_turn(&mut fixture.state, &web);
        apply(
            &mut fixture.state,
            [
                Message::SelectSession(child),
                Message::SelectTab(Tab::Review),
            ],
        );
        answer(&mut fixture, START, HEAD, diff());
        assert_eq!(fixture.state.tab, Tab::Review);
        assert_eq!(
            fixture.state.app.review_view().unwrap().review.summary,
            "Added the retry loop."
        );

        // Once the child's review is approved, G goes from its Review tab to the web child's.
        apply(
            &mut fixture.state,
            [Message::Key(BareKey::Enter), Message::Key(BareKey::G)],
        );

        assert_eq!(fixture.state.tab, Tab::Review);
        assert_eq!(fixture.state.app.current_session(), Some(web));
        let model = fixture.state.app.review_view().unwrap();
        assert_eq!(model.review.summary, "Added the page.");
        assert_eq!(model.content, ReviewContent::Loading);
        fixture.git.set_diff(&folder, Some(START), HEAD, diff());
        let _task = settle_git(&mut fixture.state, &fixture.git);
        assert!(matches!(
            fixture.state.app.review_view().unwrap().content,
            ReviewContent::Loaded { .. }
        ));
    }

    #[test]
    fn a_first_review_loads_while_the_tab_shows() {
        let mut fixture = reviewed();
        let (web, folder) = web_child(&mut fixture);
        apply(
            &mut fixture.state,
            [
                Message::SelectSession(web.clone()),
                Message::SelectTab(Tab::Review),
            ],
        );
        assert_eq!(fixture.state.tab, Tab::Review);
        assert_eq!(fixture.state.app.review_view(), None);
        fixture.git.set_diff(&folder, Some(START), HEAD, diff());

        // The review opens during the agent's turn, so it cannot be decided yet.
        request_review(&mut fixture, &web, &folder, HEAD);

        assert_eq!(fixture.state.app.approvable_review(), None);
        assert!(matches!(
            fixture.state.app.review_view().unwrap().content,
            ReviewContent::Loaded { .. }
        ));
    }

    #[test]
    fn a_new_review_loads_once_it_can_be_decided() {
        let mut fixture = on_the_tab();
        let child = fixture.child.clone();
        let folder = fixture.child_folder.clone();
        fixture
            .state
            .app
            .submit_prompt("Changes after review: rename it")
            .unwrap();
        let next = "0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c";
        fixture.git.set_head(&folder, next);
        fixture.git.set_merge_base(&folder, HEAD, "HEAD", HEAD);
        crate::test_support::deliver_tool(
            &mut fixture.state,
            child.clone(),
            PartiturTool::RequestReview {
                summary: "Renamed it.".into(),
            },
        );
        let _task = settle_git(&mut fixture.state, &fixture.git);
        // While the turn runs the tab keeps the review it loaded.
        assert_eq!(fixture.state.app.review_view().unwrap().number, 1);

        end_turn(&mut fixture.state, &child);

        let model = fixture.state.app.review_view().unwrap();
        assert_eq!((model.number, model.open), (2, true));
        assert_eq!(model.content, ReviewContent::Loading);
    }

    #[test]
    fn a_new_load_closes_the_open_menu() {
        let mut fixture = on_the_tab();
        let child = fixture.child.clone();
        let folder = fixture.child_folder.clone();
        fixture
            .state
            .app
            .submit_prompt("Changes after review: rename it")
            .unwrap();
        let next = "0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c";
        fixture.git.set_head(&folder, next);
        fixture.git.set_merge_base(&folder, HEAD, "HEAD", HEAD);
        crate::test_support::deliver_tool(
            &mut fixture.state,
            child.clone(),
            PartiturTool::RequestReview {
                summary: "Renamed it.".into(),
            },
        );
        let _task = settle_git(&mut fixture.state, &fixture.git);
        apply(
            &mut fixture.state,
            [Message::Review(ReviewMessage::Menu(Menu::Commits))],
        );
        assert_eq!(fixture.state.review.menu, Some(Menu::Commits));

        // The new review loads once it can be decided: the menu of the old one is gone.
        end_turn(&mut fixture.state, &child);

        assert_eq!(fixture.state.app.review_view().unwrap().number, 2);
        assert_eq!(fixture.state.review.menu, None);
        // So Enter approves rather than closing a menu nobody sees.
        apply(&mut fixture.state, [Message::Key(BareKey::Enter)]);
        assert_eq!(fixture.state.app.approvable_review(), None);
    }

    #[test]
    fn request_changes_prefills_the_prompt() {
        let mut fixture = on_the_tab();
        shown_composer(&mut fixture.state).prompt = text_editor::Content::with_text("rename it");

        let mut ui = simulator(window(&fixture.state));
        ui.click("Request changes").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(messages, [Message::Review(ReviewMessage::RequestChanges)]);
        apply(&mut fixture.state, messages);

        assert_eq!(fixture.state.tab, Tab::Session);
        assert_eq!(
            composer_of(&fixture.state).prompt.text(),
            "Changes after review: rename it"
        );
        assert!(fixture.state.app.review_view().unwrap().open);
    }

    #[test]
    fn collapsed_file_expands_on_click() {
        let mut fixture = reviewed();
        apply(&mut fixture.state, [Message::SelectTab(Tab::Review)]);
        let large: Vec<DiffLine> = (1..=5_001)
            .map(|number| line(LineKind::Added, None, Some(number), "x"))
            .collect();
        let large = Diff {
            files: vec![file("big.txt", FileStatus::Added, large)],
        };
        answer(&mut fixture, START, HEAD, large);

        let mut ui = simulator(window(&fixture.state));
        assert_eq!(shown(&mut ui, "+ x"), 0);
        ui.click("5001 lines, show").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(messages, [Message::Review(ReviewMessage::Expand(0))]);
        apply(&mut fixture.state, messages);

        let ReviewContent::Loaded { collapsed, .. } =
            fixture.state.app.review_view().unwrap().content
        else {
            panic!("the diff is loaded");
        };
        assert_eq!(collapsed, [false]);
        let mut ui = simulator(window(&fixture.state));
        assert_eq!(shown(&mut ui, "5001 lines, show"), 0);
        assert!(shown(&mut ui, "+ x") > 0);
    }

    #[test]
    fn file_heights_and_offsets_follow_the_rows() {
        let mut binary = file("logo.png", FileStatus::Added, Vec::new());
        binary.binary = true;
        binary.hunks.clear();
        let folded = file("big.txt", FileStatus::Added, Vec::new());
        let mut two_hunks = file(
            "two.rs",
            FileStatus::Modified,
            vec![
                line(LineKind::Context, Some(1), Some(1), "a"),
                line(LineKind::Added, None, Some(2), "b"),
            ],
        );
        two_hunks.hunks.push(Hunk {
            header: "@@ -9,3 +10,3 @@".to_owned(),
            lines: vec![
                line(LineKind::Context, Some(9), Some(10), "c"),
                line(LineKind::Removed, Some(10), None, "d"),
                line(LineKind::Added, None, Some(11), "e"),
            ],
        });

        assert!((file_height(&binary, false) - 60.0).abs() < f32::EPSILON);
        assert!((file_height(&folded, true) - 72.0).abs() < f32::EPSILON);
        // Two hunk headers and five lines: seven rows.
        assert!((file_height(&two_hunks, false) - 168.0).abs() < f32::EPSILON);
        let files = [binary, folded, two_hunks];
        let collapsed = [false, true, false];
        assert!(file_offset(&files, &collapsed, 0, 0.0).abs() < f32::EPSILON);
        assert!((file_offset(&files, &collapsed, 2, 0.0) - 132.0).abs() < f32::EPSILON);
        assert!((file_offset(&files, &collapsed, 3, 0.0) - 300.0).abs() < f32::EPSILON);
        // A message above the files moves each of them down by its height.
        assert!((file_offset(&files, &collapsed, 2, 84.0) - 216.0).abs() < f32::EPSILON);
    }

    #[test]
    fn scrolling_to_a_file_scrolls_to_its_offset() {
        let mut fixture = reviewed();
        apply(&mut fixture.state, [Message::SelectTab(Tab::Review)]);
        let mut files = diff().files;
        files.insert(
            0,
            file(
                "big.txt",
                FileStatus::Added,
                (1..=5_001)
                    .map(|number| line(LineKind::Added, None, Some(number), "x"))
                    .collect(),
            ),
        );
        answer(&mut fixture, START, HEAD, Diff { files });

        let _task = apply_one(
            &mut fixture.state,
            Message::Review(ReviewMessage::ScrollToFile(2)),
        );

        // The folded first file and the second one lie above the third.
        assert!((fixture.state.review.top - (72.0 + 114.0)).abs() < f32::EPSILON);
        let _task = apply_one(
            &mut fixture.state,
            Message::Review(ReviewMessage::ScrollToFile(0)),
        );
        assert!(fixture.state.review.top.abs() < f32::EPSILON);
        let ReviewContent::Loaded { collapsed, .. } =
            fixture.state.app.review_view().unwrap().content
        else {
            panic!("the diff is loaded");
        };
        assert_eq!(collapsed, [false, false, false]);
    }

    #[test]
    fn only_the_rows_in_view_are_built() {
        let mut fixture = reviewed();
        apply(&mut fixture.state, [Message::SelectTab(Tab::Review)]);
        let long = "y".repeat(400);
        let mut lines: Vec<DiffLine> = (1..=4_000)
            .map(|number| line(LineKind::Added, None, Some(number), "x"))
            .collect();
        lines.push(line(LineKind::Added, None, Some(4_001), &long));
        let files = vec![file("long.txt", FileStatus::Added, lines)];
        answer(&mut fixture, START, HEAD, Diff { files });

        let mut ui = simulator(window(&fixture.state));
        let built = shown(&mut ui, "+ x");
        assert!(built > 20 && built < 200, "{built}");
        assert_eq!(shown(&mut ui, "2776"), 0);
        drop(ui);
        // The long line widens the diff, which scrolls sideways rather than cutting it off.
        assert!(fixture.state.review.widest > 400.0 * CHAR_WIDTH);

        apply(
            &mut fixture.state,
            [Message::Review(ReviewMessage::Scrolled(50_000.0))],
        );
        let mut ui = simulator(window(&fixture.state));
        assert_eq!(shown(&mut ui, "2776"), 1);
        assert_eq!(shown(&mut ui, "2700"), 0);
        assert_eq!(shown(&mut ui, "1"), 0);
        assert!(shown(&mut ui, "+ x") < 120);
    }

    #[test]
    fn a_short_diff_spans_the_pane() {
        let fixture = on_the_tab();
        let mut ui = simulator(window(&fixture.state));
        let pane = ui.find(Id::new(DIFF)).unwrap().bounds();
        let rows = ui.find(Id::new(DIFF_ROWS)).unwrap().bounds();

        // The diff fills the frame the header stands in, from its left edge to its right one.
        let header = ui.find(Id::new("review-commits")).unwrap().bounds();
        assert!((pane.x - header.x).abs() < 1.0, "{pane:?} {header:?}");
        assert!(pane.x >= layout::MARGIN_X - 1.0, "{pane:?}");
        assert!(
            pane.width > 600.0 && pane.width <= layout::FRAME_WIDTH,
            "{pane:?}"
        );
        assert!((rows.width - pane.width).abs() < 1.0, "{rows:?} {pane:?}");
        assert!((content_width(100.0, 887.0) - 887.0).abs() < f32::EPSILON);
        assert!((content_width(1_200.0, 887.0) - 1_200.0).abs() < f32::EPSILON);
    }

    #[test]
    fn scope_segments_appear_after_a_change_request() {
        let mut fixture = on_the_tab();
        let child = fixture.child.clone();
        let folder = fixture.child_folder.clone();
        let mut ui = simulator(window(&fixture.state));
        assert_eq!(shown(&mut ui, "Since last approval"), 0);
        drop(ui);

        fixture
            .state
            .app
            .submit_prompt("Changes after review: rename it")
            .unwrap();
        let next = "0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c";
        fixture.git.set_head(&folder, next);
        fixture.git.set_merge_base(&folder, HEAD, "HEAD", HEAD);
        crate::test_support::deliver_tool(
            &mut fixture.state,
            child.clone(),
            PartiturTool::RequestReview {
                summary: "Renamed it.".into(),
            },
        );
        let _task = settle_git(&mut fixture.state, &fixture.git);
        end_turn(&mut fixture.state, &child);
        // The tab follows the new review once it can be decided.
        answer(&mut fixture, HEAD, next, diff());
        let model = fixture.state.app.review_view().unwrap();
        assert_eq!((model.number, model.open), (2, true));

        let mut ui = simulator(window(&fixture.state));
        assert_eq!(shown(&mut ui, "This round"), 1);
        // The reviews picker shows the review on screen, and its menu opens any other.
        assert_eq!(shown(&mut ui, "Review 2 · e4f5a6b..0f1e2d3 · waiting"), 1);
        ui.click("Since last approval").unwrap();
        ui.click("Review 2 · e4f5a6b..0f1e2d3 · waiting").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(
            messages,
            [
                Message::Review(ReviewMessage::Scope(ReviewScope::SinceApproval)),
                Message::Review(ReviewMessage::Menu(Menu::Past)),
            ]
        );
        apply(
            &mut fixture.state,
            [Message::Review(ReviewMessage::Menu(Menu::Past))],
        );
        let mut ui = simulator(window(&fixture.state));
        ui.click("Review 1 · a1b2c3d..e4f5a6b · changes requested by you")
            .unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        let first = model.past.last().unwrap().id.clone();
        assert_eq!(messages, [Message::Review(ReviewMessage::Past(first))]);
        apply(&mut fixture.state, messages);
        let model = fixture.state.app.review_view().unwrap();
        assert_eq!((model.number, model.open), (1, false));
    }

    /// The body of the second commit of [`with_a_picked_commit`].
    const BODY: &str = "The loop gave up after one try.\n\nCount every attempt and stop at three.";

    /// The reviewed child on the Review tab, showing the diff of its second commit alone,
    /// whose message has [`BODY`].
    fn with_a_picked_commit() -> Orchestrated {
        let mut fixture = on_the_tab();
        let folder = fixture.child_folder.clone();
        let mut second = commit(HEAD, "fix: count the attempts");
        second.body = BODY.to_owned();
        fixture.git.set_log(
            &folder,
            START,
            HEAD,
            vec![commit("c3d4e5f6", "feat: add the retry loop"), second],
        );
        apply(
            &mut fixture.state,
            [Message::Review(ReviewMessage::Scope(ReviewScope::Commit(
                HEAD.into(),
            )))],
        );
        fixture
            .git
            .set_diff(&folder, Some(&format!("{HEAD}^")), HEAD, diff());
        let _task = settle_git(&mut fixture.state, &fixture.git);
        assert!(matches!(
            fixture.state.app.review_view().unwrap().content,
            ReviewContent::Loaded { .. }
        ));
        fixture
    }

    #[test]
    fn a_message_has_a_row_per_line() {
        let mut one = commit("e4f5a6b7c8d9", "fix: count the attempts");
        assert_eq!(message_rows(&one), 1);
        assert!((message_height(Some(&one)) - (LINE + MESSAGE_GAP)).abs() < f32::EPSILON);
        one.body = "First paragraph.\n\nSecond paragraph.".into();
        assert_eq!(message_rows(&one), 4);
        assert!((message_height(Some(&one)) - (4.0 * LINE + MESSAGE_GAP)).abs() < f32::EPSILON);
        assert!(message_height(None).abs() < f32::EPSILON);
    }

    #[test]
    fn a_long_message_line_widens_the_diff() {
        let mut long = commit("e4f5a6b7c8d9", "fix");
        assert!(widest(&diff(), Some(&long)) < 400.0 * CHAR_WIDTH);
        long.body = "x".repeat(400);
        assert!(widest(&diff(), Some(&long)) >= 400.0 * CHAR_WIDTH);
        assert!(widest(&diff(), None) < 400.0 * CHAR_WIDTH);
        let subject = commit("e4f5a6b7c8d9", &"y".repeat(400));
        assert!(widest(&diff(), Some(&subject)) >= 400.0 * CHAR_WIDTH);
    }

    #[test]
    fn a_picked_commit_shows_its_whole_message() {
        let fixture = with_a_picked_commit();
        let mut ui = simulator(window(&fixture.state));
        assert_eq!(shown(&mut ui, "e4f5a6b fix: count the attempts"), 2);
        assert_eq!(shown(&mut ui, "The loop gave up after one try."), 1);
        assert_eq!(shown(&mut ui, "Count every attempt and stop at three."), 1);
        let at = crate::clock::local_time(0);
        assert_eq!(shown(&mut ui, &format!("Ada · {at}")), 1);
        assert_eq!(shown(&mut ui, "crates/git/src/cli.rs"), 1);
        // The message widens the diff where it is the widest row.
        assert!(fixture.state.review.widest >= 38.0 * CHAR_WIDTH);
    }

    #[test]
    fn all_commits_show_no_message() {
        let mut fixture = with_a_picked_commit();
        apply(
            &mut fixture.state,
            [Message::Review(ReviewMessage::Scope(ReviewScope::Round))],
        );
        let folder = fixture.child_folder.clone();
        fixture.git.set_diff(&folder, Some(START), HEAD, diff());
        let _task = settle_git(&mut fixture.state, &fixture.git);
        let mut ui = simulator(window(&fixture.state));
        assert_eq!(shown(&mut ui, "All 2 commits"), 1);
        assert_eq!(shown(&mut ui, "The loop gave up after one try."), 0);
        assert_eq!(shown(&mut ui, "crates/git/src/cli.rs"), 1);
    }

    #[test]
    fn a_file_jump_accounts_for_the_message() {
        let mut fixture = with_a_picked_commit();
        apply(
            &mut fixture.state,
            [Message::Review(ReviewMessage::ScrollToFile(1))],
        );
        // Four rows of message and its gap, then the first file.
        let expected = 4.0 * LINE + MESSAGE_GAP + 114.0;
        assert!((fixture.state.review.top - expected).abs() < f32::EPSILON);
    }

    #[test]
    fn the_message_scrolls_away_with_the_diff() {
        let mut fixture = with_a_picked_commit();
        let folder = fixture.child_folder.clone();
        let lines: Vec<DiffLine> = (1..=4_000)
            .map(|number| line(LineKind::Added, None, Some(number), "x"))
            .collect();
        let files = vec![file("long.txt", FileStatus::Added, lines)];
        fixture
            .git
            .set_diff(&folder, Some(&format!("{HEAD}^")), HEAD, Diff { files });
        apply(&mut fixture.state, [Message::Review(ReviewMessage::Retry)]);
        let _task = settle_git(&mut fixture.state, &fixture.git);
        let mut ui = simulator(window(&fixture.state));
        assert_eq!(shown(&mut ui, "The loop gave up after one try."), 1);
        drop(ui);

        apply(
            &mut fixture.state,
            [Message::Review(ReviewMessage::Scrolled(50_000.0))],
        );
        let mut ui = simulator(window(&fixture.state));
        assert_eq!(shown(&mut ui, "The loop gave up after one try."), 0);
        // The rows in view are those the message's height leaves there.
        assert_eq!(shown(&mut ui, "2771"), 1);
    }

    #[test]
    fn a_loaded_diff_asks_for_its_colours_once() {
        let mut fixture = on_the_tab();
        assert!(fixture.state.review.wanted.is_some());
        assert_eq!(fixture.state.review.run, 1);
        assert!(fixture.state.review.highlights.is_none());

        apply(
            &mut fixture.state,
            [Message::Review(ReviewMessage::Menu(Menu::Files))],
        );
        assert_eq!(fixture.state.review.run, 1);

        settle_colours(&mut fixture.state);
        let highlights = fixture.state.review.highlights.clone().unwrap();
        // `retry.rs` adds `pub fn retry() {}`, whose keywords are coloured.
        assert!(!highlights.line(1, 0, 0).is_empty());
        apply(
            &mut fixture.state,
            [Message::Review(ReviewMessage::Menu(Menu::Files))],
        );
        assert_eq!(fixture.state.review.run, 1);
    }

    #[test]
    fn a_diff_without_known_files_asks_once_too() {
        let mut fixture = reviewed();
        apply(&mut fixture.state, [Message::SelectTab(Tab::Review)]);
        answer(&mut fixture, START, HEAD, Diff { files: Vec::new() });
        assert_eq!(fixture.state.review.run, 1);
        settle_colours(&mut fixture.state);
        apply(
            &mut fixture.state,
            [Message::Review(ReviewMessage::Menu(Menu::Files))],
        );
        assert_eq!(fixture.state.review.run, 1);
        let _ui = simulator(window(&fixture.state));
    }

    #[test]
    fn an_answer_for_an_earlier_run_is_dropped() {
        let mut fixture = on_the_tab();
        let stale = fixture.state.review.run;
        let folder = fixture.child_folder.clone();
        let from = format!("{HEAD}^");
        fixture.git.set_diff(&folder, Some(&from), HEAD, diff());
        apply(
            &mut fixture.state,
            [Message::Review(ReviewMessage::Scope(ReviewScope::Commit(
                HEAD.to_owned(),
            )))],
        );
        let _task = settle_git(&mut fixture.state, &fixture.git);
        assert_eq!(fixture.state.review.run, stale + 1);

        let colours = Arc::new(highlight::highlight(&diff(), &[false, false], true));
        apply(
            &mut fixture.state,
            [Message::Review(ReviewMessage::Highlighted {
                run: stale,
                highlights: Arc::clone(&colours),
            })],
        );
        assert!(fixture.state.review.highlights.is_none());

        apply(
            &mut fixture.state,
            [Message::Review(ReviewMessage::Highlighted {
                run: stale + 1,
                highlights: colours,
            })],
        );
        assert!(fixture.state.review.highlights.is_some());
    }

    #[test]
    fn a_theme_change_asks_again() {
        let mut fixture = on_the_tab();
        settle_colours(&mut fixture.state);
        assert_eq!(
            fixture.state.review.wanted.as_ref().map(|wanted| wanted.1),
            Some(true)
        );

        apply(&mut fixture.state, [Message::SystemTheme(Mode::Light)]);

        assert!(fixture.state.review.highlights.is_none());
        assert_eq!(fixture.state.review.run, 2);
        assert_eq!(
            fixture.state.review.wanted.as_ref().map(|wanted| wanted.1),
            Some(false)
        );
    }

    #[test]
    fn unfolding_a_file_asks_for_it_and_keeps_the_colours() {
        let mut fixture = reviewed();
        apply(&mut fixture.state, [Message::SelectTab(Tab::Review)]);
        let large: Vec<DiffLine> = (1..=5_001)
            .map(|number| line(LineKind::Added, None, Some(number), "let x = 1;"))
            .collect();
        let large = Diff {
            files: vec![file("big.rs", FileStatus::Added, large)],
        };
        answer(&mut fixture, START, HEAD, large);
        settle_colours(&mut fixture.state);
        let folded = fixture.state.review.highlights.clone().unwrap();
        assert!(folded.line(0, 0, 0).is_empty());

        apply(
            &mut fixture.state,
            [Message::Review(ReviewMessage::Expand(0))],
        );

        assert_eq!(fixture.state.review.run, 1);
        assert!(fixture.state.review.highlights.is_some());
        settle_colours(&mut fixture.state);
        let unfolded = fixture.state.review.highlights.clone().unwrap();
        assert!(!unfolded.line(0, 0, 0).is_empty());
    }

    #[test]
    fn files_unfolded_one_after_another_are_all_coloured() {
        let mut fixture = reviewed();
        apply(&mut fixture.state, [Message::SelectTab(Tab::Review)]);
        let large = || -> Vec<DiffLine> {
            (1..=5_001)
                .map(|number| line(LineKind::Added, None, Some(number), "let x = 1;"))
                .collect()
        };
        let both = Diff {
            files: vec![
                file("one.rs", FileStatus::Added, large()),
                file("two.rs", FileStatus::Added, large()),
            ],
        };
        answer(&mut fixture, START, HEAD, both.clone());
        settle_colours(&mut fixture.state);
        let run = fixture.state.review.run;

        // The first file's colours are still on their way when the second is unfolded.
        apply(
            &mut fixture.state,
            [Message::Review(ReviewMessage::Expand(0))],
        );
        let first = Arc::new(highlight::highlight(&both, &[false, true], true));
        apply(
            &mut fixture.state,
            [Message::Review(ReviewMessage::Expand(1))],
        );
        let second = Arc::new(highlight::highlight(&both, &[true, false], true));
        assert_eq!(fixture.state.review.run, run);

        // They arrive out of order, and each colours its own file.
        for highlights in [second, first] {
            apply(
                &mut fixture.state,
                [Message::Review(ReviewMessage::Highlighted {
                    run,
                    highlights,
                })],
            );
        }
        let highlights = fixture.state.review.highlights.clone().unwrap();
        assert!(!highlights.line(0, 0, 0).is_empty());
        assert!(!highlights.line(1, 0, 0).is_empty());

        // Nothing is asked for twice.
        apply(
            &mut fixture.state,
            [Message::Review(ReviewMessage::Menu(Menu::Files))],
        );
        assert_eq!(
            fixture
                .state
                .review
                .wanted
                .as_ref()
                .map(|wanted| wanted.2.clone()),
            Some(vec![true, true])
        );
    }

    #[test]
    fn colours_do_not_close_an_open_menu() {
        let mut fixture = on_the_tab();
        apply(
            &mut fixture.state,
            [Message::Review(ReviewMessage::Menu(Menu::Commits))],
        );
        settle_colours(&mut fixture.state);
        assert!(fixture.state.review.highlights.is_some());
        assert_eq!(fixture.state.review.menu, Some(Menu::Commits));
    }

    #[test]
    fn a_coloured_diff_draws_without_changing_its_rows() {
        let mut fixture = on_the_tab();
        let mut ui = simulator(window(&fixture.state));
        let plain = (shown(&mut ui, "120"), shown(&mut ui, "@@ -120,2 +120,2 @@"));
        assert!(shown(&mut ui, "+ pub fn retry() {}") > 0);
        drop(ui);

        settle_colours(&mut fixture.state);

        let mut ui = simulator(window(&fixture.state));
        assert_eq!(
            (shown(&mut ui, "120"), shown(&mut ui, "@@ -120,2 +120,2 @@")),
            plain
        );
        // A coloured line is rich text, which shows the same text.
        assert_eq!(shown(&mut ui, "+ pub fn retry() {}"), 1);
    }

    #[test]
    fn a_coloured_line_is_cut_at_its_spans() {
        let added = line(LineKind::Added, None, Some(1), "\tlet ä = 1;");
        let red = iced::Color::from_rgb(1.0, 0.0, 0.0);
        // `let` after the four spaces of the tab, and `1`.
        let spans = [(4..7, red), (13..14, red), (90..99, red)];
        let parts: Vec<(String, Option<iced::Color>)> = line_parts(&added, &spans);
        assert_eq!(
            parts,
            [
                ("+ ".to_owned(), None),
                ("    ".to_owned(), None),
                ("let".to_owned(), Some(red)),
                (" ä = ".to_owned(), None),
                ("1".to_owned(), Some(red)),
                (";".to_owned(), None),
            ]
        );
    }

    #[test]
    fn shown_len_counts_what_shown_text_shows() {
        for text in ["", "plain", "\tindented", "a\tb\t\tc", "ümlaut\t"] {
            for kind in [LineKind::Context, LineKind::Added, LineKind::Removed] {
                let diff_line = line(kind, None, None, text);
                assert_eq!(
                    shown_len(&diff_line),
                    shown_text(&diff_line).chars().count(),
                    "{text:?}"
                );
            }
        }
    }

    #[test]
    fn a_session_waiting_only_at_its_review_awaits_review() {
        let mut fixture = reviewed();
        apply(&mut fixture.state, [Message::SelectTab(Tab::Projects)]);

        let mut ui = simulator(window(&fixture.state));

        assert_eq!(shown(&mut ui, "awaits review"), 1);
        ui.find("1 review waiting").unwrap();
        assert!(ui.find("1 asks you").is_err());
        assert!(ui.find("1 gate waiting").is_err());
    }

    #[test]
    fn tree_row_reads_review_while_one_is_open() {
        let mut fixture = reviewed();
        apply(&mut fixture.state, [Message::SelectTab(Tab::Projects)]);
        let mut ui = simulator(window(&fixture.state));
        assert_eq!(shown(&mut ui, "review"), 1);
        drop(ui);

        apply(
            &mut fixture.state,
            [
                Message::SelectTab(Tab::Review),
                Message::Review(ReviewMessage::Approve),
                Message::SelectTab(Tab::Projects),
            ],
        );
        let mut ui = simulator(window(&fixture.state));
        assert_eq!(shown(&mut ui, "review"), 0);
    }
}
