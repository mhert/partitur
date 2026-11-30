//! The Review tab: the commits a session asked the user to review, and their diff. The
//! toolbar's Review tab (`Ctrl 5`) is disabled for a session that is not reviewed and has no
//! review from before.
//!
//! Under the breadcrumb a header reads `Review N · <from>..<to> · K commits · requested HH:MM`
//! and where the review stands: `waiting` while it is open, else its decision and who made it
//! (`approved by you`). Under it stand the agent's summary, a note when history was rewritten
//! since the last review, and, once a review follows a request for changes, the switch between
//! `This round` and `Since last approval`. On the left the commits are listed (a click shows
//! that commit's diff alone, a second click the whole range again), then the changed files (a
//! click scrolls the diff to the file, unfolding it first), then, when the session has more
//! than one, its reviews, any of which opens. On the right is the unified diff in the
//! monospaced font: per file a header with its path and counts, then its hunks, each line with
//! its old and new line numbers on the theme's added or removed background. A large file
//! starts folded behind an `N lines, show` button, and a binary file reads `binary`. The diff
//! is a plain column of one cheap row per line in a scrollable, all rows of a fixed height,
//! so the offset of a file is known without measuring.
//!
//! While git reads the commits and the diff the pane says `loading…`; when it fails, it shows
//! the error and a `retry` link. Nothing here waits for git: the core asks it in the
//! background, and the tab loads what it shows when it opens, when another session is
//! selected while it is open, and when a new review can be decided ([`follow`]).
//!
//! While the review is open a bar at the foot approves it (also with Enter, which on this tab
//! approves nothing else), asks for changes and tells what approving sends. Both buttons are
//! enabled only while the review can be decided, which an archived session or one in a turn
//! cannot. Asking for changes opens the Session tab with `Changes after review: ` before the
//! draft in the prompt box.

use iced::widget::text::Wrapping;
use iced::widget::{
    Column, Id, Space, button, column, container, operation, row, scrollable, text,
};
use iced::{Alignment, Element, Length, Padding, Task, alignment};
use partitur_core::{
    AppError, CommitInfo, Decider, DiffLine, FileDiff, FileStatus, LineKind, PastReview,
    REVIEW_APPROVED, REVIEW_CHANGES_PREFIX, ReviewContent, ReviewDecision, ReviewId, ReviewScope,
    ReviewView, SessionId, SessionViewModel,
};

use crate::app::{self, Message, State, Tab};
use crate::{
    badge, branch_controls, breadcrumb, clock, layout, session_view, status_pills, style, theme,
};

/// The id of the diff's scrollable, which a click on a file scrolls.
const DIFF: &str = "review-diff";

/// The height of one row of the diff: a hunk header, a line or a binary file's note.
const LINE: f32 = 18.0;

/// The height of a file's header in the diff.
const FILE_HEADER: f32 = 30.0;

/// The height of the row of a folded file's `N lines, show` button.
const FOLD: f32 = 30.0;

/// The space under each file of the diff.
const FILE_GAP: f32 = 12.0;

/// The width of the commit and file lists.
const LIST_WIDTH: f32 = 300.0;

/// The width of a line number column.
const NUMBER_WIDTH: f32 = 44.0;

/// How many characters of a commit hash are shown.
const SHORT: usize = 7;

/// What the pane says while git reads the commits and the diff.
const LOADING: &str = "loading…";

/// The note of a review whose range starts at a merge base, since history was rewritten.
const REWRITTEN: &str = "history was rewritten since the last review";

/// An interaction on the Review tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewMessage {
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
}

/// What [`follow`] compares: the tab shown, the selected session and the review that can be
/// decided, before a message.
pub(crate) struct Followed {
    tab: Tab,
    session: Option<SessionId>,
    approvable: Option<ReviewId>,
}

impl Followed {
    /// What `state` shows now. Cheap enough to take before every message.
    pub(crate) fn of(state: &State) -> Self {
        Self {
            tab: state.tab,
            session: state.app.current_session(),
            approvable: state.app.approvable_review(),
        }
    }
}

/// Loads the open review, else the latest, of the selected session while the Review tab
/// shows, when that changed since `before`: the tab opened, another session was selected, or
/// a review that was not can now be decided, as a new one once its turn ended. A session
/// without a review yet loads nothing; any other failure shows in the error bar.
pub(crate) fn follow(state: &mut State, before: &Followed) {
    if state.tab != Tab::Review {
        return;
    }
    let now = Followed::of(state);
    let moved = now.tab != before.tab || now.session != before.session;
    let decidable = now.approvable.is_some() && now.approvable != before.approvable;
    if !moved && !decidable {
        return;
    }
    match state.app.show_review(None, ReviewScope::Round) {
        Ok(()) | Err(AppError::NoReview(_)) => {}
        Err(error) => {
            app::report(&mut state.error, Err::<(), _>(error));
        }
    }
}

/// Applies `message` to `state`; what the core refuses shows in the error bar.
pub(crate) fn update(state: &mut State, message: ReviewMessage) -> Task<Message> {
    match message {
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
    }
}

/// What Enter does on the Review tab when no widget took the key: it approves the open review
/// when it can be decided, then shows the transcript's end; otherwise nothing.
pub(crate) fn press_enter(state: &mut State) -> Task<Message> {
    let Some(session) = state
        .app
        .approvable_review()
        .and(state.app.current_session())
    else {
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
        diff, collapsed, ..
    } = &model.content
    else {
        return Task::none();
    };
    if collapsed.get(index) == Some(&true) {
        state.app.expand_review_file(index);
    }
    let y = diff
        .files
        .iter()
        .zip(collapsed)
        .take(index)
        .map(|(file, folded)| file_height(file, *folded))
        .sum();
    operation::scroll_to(Id::new(DIFF), operation::AbsoluteOffset { x: 0.0, y })
}

/// The height the diff gives `file`, `folded` or not, the space under it included.
fn file_height(file: &FileDiff, folded: bool) -> f32 {
    let body = if file.binary {
        LINE
    } else if folded {
        FOLD
    } else {
        file.hunks
            .iter()
            .map(|hunk| LINE * rows(hunk.lines.len() + 1))
            .sum()
    };
    FILE_HEADER + body + FILE_GAP
}

/// `count` rows as a factor of a row's height.
fn rows(count: usize) -> f32 {
    f32::from(u16::try_from(count).unwrap_or(u16::MAX))
}

/// The Review tab of the session `session`, showing `model`. The bar's buttons are enabled
/// when the review is `approvable`, as the core tells it.
pub(crate) fn view<'a>(
    session: &SessionViewModel<'_>,
    model: &ReviewView,
    approvable: bool,
) -> Element<'a, Message> {
    let mut page = column![breadcrumb::breadcrumb(
        &session.breadcrumb,
        status_pills::trailing(session)
    )];
    if let Some(archived) = session.archived {
        page = page.push(layout::archived_banner(&session.id, archived));
    }
    page = page.push(layout::framed(
        heading(model),
        Padding::ZERO.top(16).bottom(12),
    ));
    page = page.push(style::hairline(|tokens| tokens.border_soft));
    let body = row![
        container(scrollable(lists(model)).height(Length::Fill))
            .width(LIST_WIDTH)
            .padding(Padding::ZERO.top(12).right(12)),
        container(Space::new())
            .width(1)
            .height(Length::Fill)
            .style(style::fill(|tokens| tokens.border_soft)),
        container(pane(&model.content))
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(Padding::ZERO.top(12).left(12)),
    ];
    page = page.push(layout::framed(body, Padding::ZERO).height(Length::Fill));
    if model.open {
        page = page.push(bar(approvable));
    }
    page.into()
}

/// The header, the summary, the note on rewritten history and the scope switch.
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
    let mut heading = Column::new()
        .spacing(8)
        .push(text(header).size(theme::SMALL).font(theme::UI_MEDIUM));
    heading = heading.push(text(review.summary.clone()).style(style::soft));
    if review.rewritten {
        heading = heading.push(
            text(REWRITTEN)
                .size(theme::SMALL)
                .style(style::ink(|tokens| tokens.asks_you.fg)),
        );
    }
    if model.offers_since_approval {
        let since = model.scope == ReviewScope::SinceApproval;
        heading = heading.push(branch_controls::switch(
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
    heading.into()
}

/// Where a review stands: `waiting` while `open`, else its `decision` and who made it.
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

/// The left column: the commits and files of the loaded scope, and the session's reviews when
/// it has more than one.
fn lists<'a>(model: &ReviewView) -> Element<'a, Message> {
    let mut lists = Column::new().spacing(2);
    if let ReviewContent::Loaded { commits, diff, .. } = &model.content {
        lists = lists.push(list_heading("Commits"));
        for commit in commits {
            lists = lists.push(commit_row(commit, &model.scope));
        }
        lists = lists.push(list_heading("Files"));
        for (index, file) in diff.files.iter().enumerate() {
            let label = format!(
                "{} {}  +{} −{}",
                status_letter(file.status),
                file_path(file),
                file.added,
                file.removed
            );
            lists = lists.push(list_button(
                label,
                false,
                ReviewMessage::ScrollToFile(index),
            ));
        }
    }
    if model.past.len() > 1 {
        lists = lists.push(list_heading("Reviews"));
        for past in &model.past {
            lists = lists.push(past_row(past, &model.review.id));
        }
    }
    lists.into()
}

/// A heading over one of the lists.
fn list_heading<'a>(label: &'static str) -> Element<'a, Message> {
    container(
        text(label)
            .size(theme::SMALL)
            .font(theme::UI_SEMIBOLD)
            .style(style::muted),
    )
    .padding(Padding::ZERO.top(10).bottom(4))
    .into()
}

/// A row of a list that sends `message`, on the selection colour when `selected`.
fn list_button<'a>(label: String, selected: bool, message: ReviewMessage) -> Element<'a, Message> {
    let style = if selected {
        style::selected_row_button
    } else {
        style::row_button
    };
    button(text(label).size(theme::SMALL).wrapping(Wrapping::None))
        .width(Length::Fill)
        .padding([3, 6])
        .style(style)
        .on_press(Message::Review(message))
        .into()
}

/// A commit's row: `●` when its diff alone is shown, which a click leaves, else `○`, which a
/// click shows.
fn commit_row<'a>(commit: &CommitInfo, scope: &ReviewScope) -> Element<'a, Message> {
    let selected = matches!(scope, ReviewScope::Commit(sha) if *sha == commit.sha);
    let (mark, next) = if selected {
        ("●", ReviewScope::Round)
    } else {
        ("○", ReviewScope::Commit(commit.sha.clone()))
    };
    let label = format!("{mark} {} {}", short(&commit.sha), commit.subject);
    list_button(label, selected, ReviewMessage::Scope(next))
}

/// A row of the session's reviews, on the selection colour for the one `shown`.
fn past_row<'a>(past: &PastReview, shown: &ReviewId) -> Element<'a, Message> {
    let label = format!(
        "Review {} · {}..{} · {}",
        past.number,
        short(&past.from),
        short(&past.to),
        standing(past.decision.is_none(), past.decision)
    );
    list_button(
        label,
        past.id == *shown,
        ReviewMessage::Past(past.id.clone()),
    )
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

/// The right pane: `loading…`, the error with a retry link, or the diff.
fn pane<'a>(content: &ReviewContent) -> Element<'a, Message> {
    match content {
        ReviewContent::Loading => text(LOADING).style(style::muted).into(),
        ReviewContent::Failed(error) => column![
            text(error.clone()).style(style::ink(|tokens| tokens.failed.fg)),
            button(text("retry").size(theme::SMALL))
                .padding(0)
                .style(style::link_button)
                .on_press(Message::Review(ReviewMessage::Retry)),
        ]
        .spacing(8)
        .into(),
        ReviewContent::Loaded {
            diff, collapsed, ..
        } => {
            let files = diff.files.iter().enumerate().map(|(index, file)| {
                let folded = collapsed.get(index).copied().unwrap_or(false);
                file_section(index, file, folded)
            });
            scrollable(Column::with_children(files))
                .id(Id::new(DIFF))
                .height(Length::Fill)
                .into()
        }
    }
}

/// One file of the diff, as tall as [`file_height`] says: its header, then its hunks, the
/// button that unfolds it while it is `folded`, or `binary`.
fn file_section<'a>(index: usize, file: &FileDiff, folded: bool) -> Element<'a, Message> {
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
    let mut section = Column::new().push(header);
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
            .align_y(Alignment::Center),
        );
    } else {
        for hunk in &file.hunks {
            section = section.push(fixed(
                text(hunk.header.clone())
                    .size(theme::SMALL)
                    .font(theme::MONO)
                    .style(style::muted)
                    .wrapping(Wrapping::None),
            ));
            for line in &hunk.lines {
                section = section.push(diff_line(line));
            }
        }
    }
    section.push(Space::new().height(FILE_GAP)).into()
}

/// `content` in a row of the diff's fixed height.
fn fixed<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .height(LINE)
        .width(Length::Fill)
        .align_y(Alignment::Center)
        .into()
}

/// One line of a hunk: its old and new line numbers and its text after its marker, on the
/// background of its kind.
fn diff_line<'a>(line: &DiffLine) -> Element<'a, Message> {
    let number = |number: Option<u32>| {
        text(number.map(|number| number.to_string()).unwrap_or_default())
            .size(theme::SMALL)
            .font(theme::MONO)
            .style(style::soft)
            .width(NUMBER_WIDTH)
            .align_x(alignment::Horizontal::Right)
            .wrapping(Wrapping::None)
    };
    let marker = match line.kind {
        LineKind::Context => ' ',
        LineKind::Added => '+',
        LineKind::Removed => '-',
    };
    let content = text(format!("{marker} {}", line.text.replace('\t', "    ")))
        .size(theme::SMALL)
        .font(theme::MONO)
        .wrapping(Wrapping::None);
    container(
        row![number(line.old), number(line.new), content]
            .spacing(10)
            .align_y(Alignment::Center),
    )
    .height(LINE)
    .width(Length::Fill)
    .align_y(Alignment::Center)
    .style(style::diff_line(line.kind))
    .into()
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
    column![style::hairline(|tokens| tokens.border), bar].into()
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use iced::keyboard::{Key, Modifiers, key};
    use iced::widget::text_editor;
    use iced_test::simulator;
    use partitur_core::testing::Call;
    use partitur_core::{
        CommitInfo, Decider, Diff, DiffLine, FileDiff, FileStatus, Hunk, LineKind, PartiturTool,
        PromptContent, REVIEW_APPROVED, ReviewContent, ReviewDecision,
    };

    use super::*;
    use crate::app::{
        BareKey, Tab, tab_enabled, tab_shortcut, update as apply_one, view as window,
    };
    use crate::test_support::{
        HEAD, Orchestrated, START, end_turn, plain, reviewed, settle_git, shown,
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
        assert_eq!(shown(&mut ui, "Commits"), 1);
        assert_eq!(shown(&mut ui, "Files"), 1);
        assert_eq!(shown(&mut ui, "○ c3d4e5f feat: add the retry loop"), 1);
        assert_eq!(shown(&mut ui, "○ e4f5a6b fix: count the attempts"), 1);
        assert_eq!(shown(&mut ui, "M crates/git/src/cli.rs  +1 −1"), 1);
        assert_eq!(shown(&mut ui, "A crates/git/src/retry.rs  +1 −0"), 1);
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

        ui.click("○ c3d4e5f feat: add the retry loop").unwrap();
        ui.click("A crates/git/src/retry.rs  +1 −0").unwrap();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [
                Message::Review(ReviewMessage::Scope(ReviewScope::Commit("c3d4e5f6".into()))),
                Message::Review(ReviewMessage::ScrollToFile(1)),
            ]
        );
        let _task = apply_one(
            &mut fixture.state,
            Message::Review(ReviewMessage::ScrollToFile(1)),
        );
        apply(
            &mut fixture.state,
            [Message::Review(ReviewMessage::Scope(ReviewScope::Commit(
                "c3d4e5f6".into(),
            )))],
        );
        let folder = fixture.child_folder.clone();
        fixture
            .git
            .set_diff(&folder, Some("c3d4e5f6^"), "c3d4e5f6", diff());
        let _task = settle_git(&mut fixture.state, &fixture.git);
        let model = fixture.state.app.review_view().unwrap();
        assert_eq!(model.scope, ReviewScope::Commit("c3d4e5f6".into()));
        let mut ui = simulator(window(&fixture.state));
        assert_eq!(shown(&mut ui, "● c3d4e5f feat: add the retry loop"), 1);
        ui.click("● c3d4e5f feat: add the retry loop").unwrap();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [Message::Review(ReviewMessage::Scope(ReviewScope::Round))]
        );
    }

    #[test]
    fn a_failed_load_offers_a_retry() {
        let mut fixture = reviewed();
        apply(&mut fixture.state, [Message::SelectTab(Tab::Review)]);
        fixture.git.fail_next(
            partitur_core::testing::GitOp::Log,
            &fixture.child_folder.clone(),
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
        let mut ui = simulator(view(&session, &model, false));
        ui.click("Approve").unwrap();
        ui.click("Request changes").unwrap();
        assert_eq!(ui.into_messages().count(), 0);
    }

    #[test]
    fn request_changes_prefills_the_prompt() {
        let mut fixture = on_the_tab();
        fixture.state.session.prompt = text_editor::Content::with_text("rename it");

        let mut ui = simulator(window(&fixture.state));
        ui.click("Request changes").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(messages, [Message::Review(ReviewMessage::RequestChanges)]);
        apply(&mut fixture.state, messages);

        assert_eq!(fixture.state.tab, Tab::Session);
        assert_eq!(
            fixture.state.session.prompt.text(),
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
        ui.click("Since last approval").unwrap();
        ui.click("Review 1 · a1b2c3d..e4f5a6b · changes requested by you")
            .unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        let first = model.past.last().unwrap().id.clone();
        assert_eq!(
            messages,
            [
                Message::Review(ReviewMessage::Scope(ReviewScope::SinceApproval)),
                Message::Review(ReviewMessage::Past(first)),
            ]
        );
        apply(&mut fixture.state, messages);
        let model = fixture.state.app.review_view().unwrap();
        assert_eq!((model.number, model.open), (1, false));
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
