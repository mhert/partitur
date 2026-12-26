//! The search panel: a search over every session of every open project, by its title and by
//! its conversation, opened with Ctrl+F (⌘F on macOS) or the toolbar's button, that takes the
//! user to the session they pick.
//!
//! The panel lies over the window, which stays visible under a dimming backdrop: a card
//! with a search field and, under it, the list in two parts. The first part lists at most
//! eight of the sessions whose title, project, repository or parent matches what was typed.
//! Sessions waiting for the user come first, then running ones, then failed and
//! interrupted ones, and idle ones last, whatever was typed. A child that waits for
//! its orchestrator does not wait for the user: it is listed with the idle ones, and its
//! pill says `waits for orchestrator`. Among sessions that stand alike the best match comes
//! first, and equally good ones keep the tree's order.
//!
//! From three characters on the query also goes to the [`Search`](partitur_core::Search) port,
//! which looks through the sessions' conversations in the background; the update loop never
//! waits for it. Under the heading `Found in conversation` the second part lists at most six
//! sessions whose conversation matched and that the first part does not show, each with the
//! line of the conversation that matched under it; a title row whose session matched too shows
//! that line as well. Until the first answer since the query reached three characters arrives
//! the part says `Searching…`; while a newer query runs it keeps the last answer, so it does not
//! flicker as the user types, and only the answer to the latest query counts. When the search
//! found nothing it says `Nothing found in conversations`, which then speaks for both parts, and
//! while the store still indexes older sessions it adds `Still indexing older sessions…`. Once
//! the store has indexed them all, the query is sent again, so the sessions indexed since are
//! searched too. A shorter query that matches no title says `No session matches`.
//!
//! A row names the session, then its project and, for a spawned session, the session it
//! was spawned from, and carries its status pill; a session whose agent sent a message since
//! the user last showed it has a dot before its title, which is in the medium weight. One row
//! is highlighted; the arrow keys move the highlight over both parts as one list, and it then
//! stays on its session when a change of status or a new answer reorders the list, Enter or a
//! click opens the session on the Session tab, and Escape or a click on the backdrop closes
//! the panel, which forgets its query and its search. Archived sessions are left out of both
//! parts unless the `include archived` box under the list is checked; then they follow the
//! live ones, their titles muted and the date they were archived beside them.

use iced::widget::Widget as _;
use iced::widget::{
    Column, Row, button, checkbox, column, container, operation, space, text, text_input,
};
use iced::{Alignment, Border, Color, Element, Length, Padding, Task, Theme};
use partitur_core::{
    JumpEntry, SearchEvent, SearchHit, SearchModel, SearchRequestId, SessionId, TreeModel,
    day_month, search_scopes, searches_content,
};

use crate::app::{BareKey, Message, State};
use crate::ellipsis::keep_start;
use crate::projects_view;
use crate::theme::Tokens;
use crate::{badge, sheet, style, theme};

/// The id of the search field, which takes the focus when the panel opens.
const QUERY: &str = "jump-query";

/// What the search field says while it is empty.
const PLACEHOLDER: &str = "Search sessions…";

/// The width of the panel's card, in logical pixels.
const WIDTH: f32 = 520.0;

/// How far below the top edge of what the panel covers the card sits.
const TOP: f32 = 96.0;

/// The height of a session's row, in logical pixels.
const ROW_HEIGHT: f32 = 28.0;

/// The height of a session's row with the line of its conversation under it: room for a line
/// of text and a line of small text.
const SNIPPET_ROW_HEIGHT: f32 = 46.0;

/// The room the list keeps around its rows, and a row left and right of its content.
const LIST_PADDING: f32 = 6.0;

/// The space between the parts of a row.
const PART_GAP: f32 = 10.0;

/// The most characters of a session's title a row shows.
const TITLE_BUDGET: usize = 32;

/// The most characters of a session's project and parent a row shows.
const CONTEXT_BUDGET: usize = 28;

/// The most characters of the line of a session's conversation a row shows, so it stays on
/// one line of the card.
const SNIPPET_BUDGET: usize = 72;

/// A colour picked from the active theme's tokens.
type Ink = fn(&Tokens) -> Color;

/// What the open panel remembers between frames. A panel opens with an empty query, its first
/// row highlighted and no search sent.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct JumpState {
    /// What the user typed into the search field.
    pub(crate) query: String,
    /// The position of the highlighted row among the listed sessions when the highlight
    /// last moved.
    pub(crate) highlight: usize,
    /// The session the arrow keys moved the highlight to, which keeps it while the list
    /// reorders; `None` until they move it.
    pub(crate) held: Option<SessionId>,
    /// Whether archived sessions are listed too.
    pub(crate) include_archived: bool,
    /// The search of the conversations sent last; `None` while the query is too short.
    pub(crate) request: Option<SearchRequestId>,
    /// The sessions the latest answer found, kept until a newer answer arrives.
    pub(crate) hits: Vec<SearchHit>,
    /// Whether an answer arrived since the query last reached three characters; it stays set
    /// while newer queries run, so the part does not fall back to `Searching…` as the user
    /// types.
    pub(crate) answered: bool,
}

impl JumpState {
    /// What the panel lists over `tree`: the title matches, and the conversation matches of
    /// the hits it holds.
    fn model(&self, tree: &TreeModel) -> SearchModel {
        SearchModel::build(tree, &self.query, self.include_archived, &self.hits)
    }

    /// Every session the panel lists over `tree`, in the order the highlight walks them.
    fn listed(&self, tree: &TreeModel) -> Vec<JumpEntry> {
        self.model(tree).entries().cloned().collect()
    }

    /// Whether the conversations are searched and no answer has arrived since the query
    /// reached three characters.
    fn searching(&self) -> bool {
        self.request.is_some() && !self.answered
    }

    /// The position of the highlighted row among the `found` sessions: where the held
    /// session is listed now, or, when none is held or it is no longer listed, the last
    /// position the highlight had, kept within the list.
    fn position(&self, found: &[JumpEntry]) -> usize {
        self.held
            .as_ref()
            .and_then(|held| found.iter().position(|target| &target.id == held))
            .unwrap_or_else(|| self.highlight.min(found.len().saturating_sub(1)))
    }

    /// Moves the highlight to the row at `position` among the `found` sessions and holds
    /// its session.
    fn hold(&mut self, found: &[JumpEntry], position: usize) {
        self.highlight = position;
        self.held = found.get(position).map(|target| target.id.clone());
    }
}

/// An interaction with the search panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JumpMessage {
    /// The user asked for the panel: it opens and its search field takes the focus.
    Open,
    /// The user dismissed the panel.
    Close,
    /// The user edited the search field.
    Query(String),
    /// The user asked for the row below the highlighted one.
    HighlightNext,
    /// The user asked for the row above the highlighted one.
    HighlightPrevious,
    /// The user asked for the highlighted session.
    OpenHighlighted,
    /// The user picked a session.
    Pick(SessionId),
    /// The user checked or cleared `include archived`.
    IncludeArchived(bool),
}

/// `page` with the panel of `state` over it, listing the sessions of `tree` that match the
/// panel's query; `indexed` says whether the store has indexed every older session for the
/// search.
///
/// The backdrop takes every click meant for the page; a click on it closes the panel.
pub fn view<'a>(
    page: Element<'a, Message>,
    tree: &TreeModel,
    state: &'a JumpState,
    indexed: bool,
) -> Element<'a, Message> {
    let query = text_input(PLACEHOLDER, &state.query)
        .id(QUERY)
        .on_input(|query| Message::Jump(JumpMessage::Query(query)))
        .on_submit(Message::Jump(JumpMessage::OpenHighlighted))
        .padding([10, 16])
        .style(query_style);
    let model = state.model(tree);
    let listed: Vec<JumpEntry> = model.entries().cloned().collect();
    let highlight = state.position(&listed);
    let content = searches_content(&state.query);
    let mut list = Column::<Element<'_, Message>>::new()
        .spacing(2)
        .padding(LIST_PADDING);
    // From three characters on, the conversation part speaks for an empty list.
    if listed.is_empty() && !content {
        list = list.push(note("No session matches"));
    }
    for (position, target) in model.titles.iter().enumerate() {
        list = list.push(row(target, position == highlight));
    }
    if content {
        let snippets = listed.iter().any(|target| target.snippet.is_some());
        let status = if !model.found.is_empty() {
            None
        } else if state.searching() {
            Some("Searching…")
        } else if state.answered && !snippets {
            Some("Nothing found in conversations")
        } else {
            None
        };
        if !model.found.is_empty() || status.is_some() {
            list = list.push(
                container(
                    text("Found in conversation")
                        .size(theme::SMALL)
                        .style(style::muted),
                )
                .padding(Padding::from([0.0, PART_GAP]).top(8.0).bottom(2.0))
                .boxed(),
            );
        }
        if let Some(status) = status {
            list = list.push(note(status));
        }
        let first = model.titles.len();
        for (offset, target) in model.found.iter().enumerate() {
            list = list.push(row(target, first.saturating_add(offset) == highlight));
        }
        if !indexed {
            list = list.push(note("Still indexing older sessions…"));
        }
    }
    let include = checkbox(state.include_archived)
        .label("include archived")
        .on_toggle(|include| Message::Jump(JumpMessage::IncludeArchived(include)))
        .size(14)
        .text_size(theme::SMALL);
    let card = container(column![
        query,
        style::hairline(|tokens| tokens.border_soft),
        list,
        style::hairline(|tokens| tokens.border_soft),
        container(include)
            .id("jump-include-archived")
            .padding([8.0, 2.0 * PART_GAP]),
    ])
    .width(WIDTH)
    .style(style::card);
    sheet::modal(
        page,
        card.boxed(),
        Alignment::Start,
        Padding::ZERO.top(TOP),
        Message::Jump(JumpMessage::Close),
    )
}

/// A muted line of the list, as high as a row, that tells where the list stands.
fn note(words: &str) -> Element<'_, Message> {
    container(text(words).style(style::muted))
        .center_y(ROW_HEIGHT)
        .padding([0.0, PART_GAP])
        .boxed()
}

/// Applies `message` to the panel and returns the follow-up work.
///
/// Opening gives the search field the focus. Typing starts over at the first match and, from
/// three characters on, sends the query to the search port; a shorter query forgets the last
/// search. Checking or clearing `include archived` sends the query again over the sessions now
/// listed. The highlight stops at the first and the last listed row, and the arrow keys hold
/// the session they move it to, so it stays on that session when a change of status or a new
/// answer reorders the list. Picking a session closes the panel and selects the session the
/// way a click in the tree does, which shows it on the Session tab. Closing forgets the query
/// and the search. Everything but opening means nothing while the panel is closed.
pub fn update(state: &mut State, message: JumpMessage) -> Task<Message> {
    match message {
        JumpMessage::Open => {
            state.jump.get_or_insert_default();
            return operation::focus(QUERY);
        }
        JumpMessage::Close => state.jump = None,
        JumpMessage::Query(query) => {
            if let Some(panel) = &mut state.jump {
                panel.query = query;
                panel.highlight = 0;
                panel.held = None;
                search(state);
            }
        }
        JumpMessage::IncludeArchived(include) => {
            if let Some(panel) = &mut state.jump {
                panel.include_archived = include;
                panel.highlight = 0;
                panel.held = None;
                search(state);
                return operation::focus(QUERY);
            }
        }
        JumpMessage::HighlightNext => {
            let tree = state.app.tree();
            if let Some(panel) = &mut state.jump {
                let found = panel.listed(&tree);
                let last = found.len().saturating_sub(1);
                let next = panel.position(&found).saturating_add(1).min(last);
                panel.hold(&found, next);
            }
        }
        JumpMessage::HighlightPrevious => {
            let tree = state.app.tree();
            if let Some(panel) = &mut state.jump {
                let found = panel.listed(&tree);
                let previous = panel.position(&found).saturating_sub(1);
                panel.hold(&found, previous);
            }
        }
        JumpMessage::OpenHighlighted => {
            let highlighted = state.jump.as_ref().and_then(|panel| {
                let found = panel.listed(&state.app.tree());
                let position = panel.position(&found);
                found.into_iter().nth(position)
            });
            if let Some(target) = highlighted {
                return update(state, JumpMessage::Pick(target.id));
            }
        }
        JumpMessage::Pick(session) => {
            if state.jump.take().is_some() {
                return projects_view::select(state, session);
            }
        }
    }
    Task::none()
}

/// Sends the open panel's query to the search port under a new request id when it is long
/// enough to search the conversations, over every session the panel may list; for a shorter
/// query forgets the last search and its answer.
fn search(state: &mut State) {
    let Some(panel) = &mut state.jump else {
        return;
    };
    if !searches_content(&panel.query) {
        panel.request = None;
        panel.hits.clear();
        panel.answered = false;
        return;
    }
    state.next_search = state.next_search.wrapping_add(1);
    let request = SearchRequestId(state.next_search);
    panel.request = Some(request);
    let scopes = search_scopes(&state.app.tree(), panel.include_archived);
    state.search.search(request, panel.query.clone(), scopes);
}

/// Sends the open panel's query again once the store has indexed every older session, so that
/// sessions indexed only after the last answer are searched too; a panel that does not search
/// the conversations sends nothing. The last answer stays until the new one arrives.
pub fn indexed(state: &mut State) {
    if state
        .jump
        .as_ref()
        .is_some_and(|panel| panel.request.is_some())
    {
        search(state);
    }
}

/// Applies what the search port answered: the hits of the open panel's latest request replace
/// the ones it held; an answer to an older request, or to a panel since closed, is dropped.
pub fn found(state: &mut State, event: SearchEvent) {
    let SearchEvent::Found { request, hits } = event;
    if let Some(panel) = &mut state.jump
        && panel.request == Some(request)
    {
        panel.hits = hits;
        panel.answered = true;
    }
}

/// What the bare `key` does while the panel is open: the arrow keys move the highlight,
/// Enter opens the highlighted session and Escape closes the panel. Tab, N, A, D and F2 belong
/// to the page under the panel, which takes no keys while it is covered.
pub fn press(state: &mut State, key: BareKey) -> Task<Message> {
    let message = match key {
        BareKey::ArrowDown => JumpMessage::HighlightNext,
        BareKey::ArrowUp => JumpMessage::HighlightPrevious,
        BareKey::Enter => JumpMessage::OpenHighlighted,
        BareKey::Escape => JumpMessage::Close,
        BareKey::Tab
        | BareKey::BackTab
        | BareKey::N
        | BareKey::A
        | BareKey::D
        | BareKey::G
        | BareKey::F2
        | BareKey::Digit(_) => {
            return Task::none();
        }
    };
    update(state, message)
}

/// The search field: only its text, on the card that holds it.
fn query_style(theme: &Theme, _status: text_input::Status) -> text_input::Style {
    let tokens = theme::tokens(theme);
    text_input::Style {
        // The card shows through: a surface of the field's own would cover the card's
        // rounded corners.
        background: tokens.panel.scale_alpha(0.0).into(),
        border: Border::default(),
        placeholder: tokens.muted,
        value: tokens.text,
        selection: tokens.selection,
    }
}

/// The row of `target`, found by `jump-<id>`: its title, its project and parent, and at the
/// right its status pill; for an archived session, a muted title and the date it was
/// archived instead of the pill. A session the conversation search found has the line that
/// matched under that, in small muted text, which makes its row taller. A click picks the
/// session.
fn row<'a>(target: &JumpEntry, highlighted: bool) -> Element<'a, Message> {
    // The weaker muted colour is too faint on the selection colour.
    let (title_ink, context_ink): (Ink, Ink) = match (highlighted, target.archived) {
        (true, _) => (|tokens| tokens.text_strong, |tokens| tokens.muted_strong),
        (false, None) => (|tokens| tokens.text_soft, |tokens| tokens.muted),
        (false, Some(_)) => (|tokens| tokens.muted, |tokens| tokens.muted),
    };
    let mut line = Row::<Element<'_, Message>>::new()
        .spacing(PART_GAP)
        .align_y(Alignment::Center);
    if target.unread {
        line = line.push(projects_view::unread_dot(format!(
            "jump-unread-{}",
            target.id
        )));
    }
    let font = if target.unread {
        theme::UI_MEDIUM
    } else {
        theme::UI
    };
    line = line
        .push(
            text(keep_start(&target.title, TITLE_BUDGET))
                .font(font)
                .style(style::ink(title_ink))
                .boxed(),
        )
        .push(
            text(keep_start(&context(target), CONTEXT_BUDGET))
                .size(theme::SMALL)
                .style(style::ink(context_ink))
                .boxed(),
        )
        .push(space::horizontal().boxed());
    if let Some(mark) = target.archived {
        line = line.push(
            text(format!("archived {}", day_month(mark.at)))
                .size(theme::SMALL)
                .style(style::ink(context_ink))
                .boxed(),
        );
    } else {
        line = line.push(badge::session(
            target.status,
            target.background,
            target.delegated,
            target.awaits_review,
        ));
    }
    let look = if highlighted {
        style::selected_row_button
    } else {
        style::row_button
    };
    let (content, height): (Element<'a, Message>, f32) = match &target.snippet {
        Some(snippet) => {
            // The weaker muted colour is too faint on the selection colour.
            let ink: Ink = if highlighted {
                |tokens| tokens.muted_strong
            } else {
                |tokens| tokens.muted
            };
            let snippet = text(keep_start(snippet, SNIPPET_BUDGET))
                .size(theme::SMALL)
                .wrapping(text::Wrapping::None)
                .style(style::ink(ink));
            (
                column![line, snippet].spacing(2).boxed(),
                SNIPPET_ROW_HEIGHT,
            )
        }
        None => (line.boxed(), ROW_HEIGHT),
    };
    button(
        container(content)
            .id(format!("jump-{}", target.id))
            .center_y(Length::Fill),
    )
    .padding([0.0, PART_GAP])
    .width(Length::Fill)
    .height(height)
    .style(look)
    .on_press(Message::Jump(JumpMessage::Pick(target.id.clone())))
    .boxed()
}

/// Where `target` belongs, as its row tells it: its project and, for a spawned session,
/// the session it was spawned from.
fn context(target: &JumpEntry) -> String {
    match &target.parent {
        Some(parent) => format!("{} › {parent}", target.project),
        None => target.project.clone(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use partitur_core::testing::at;
    use std::path::PathBuf;

    use crate::test_support::simulator;
    use iced::Point;
    use iced::keyboard::key;
    use iced::widget::Id;
    use iced_test::simulator as simulate;
    use partitur_core::{
        HitRank, MatchTier, ProjectId, ProjectNode, Scope, SearchEvent, SessionNode, Status,
    };
    use tempfile::TempDir;

    use super::*;
    use crate::app::{Tab, update as update_app, view as window};
    use crate::test_support::{Orchestrated, orchestrated};
    use partitur_core::JumpModel;

    /// A session row of a tree, titled `title`, working in `repository` (empty for the whole
    /// project), with the sessions spawned from it.
    fn node(title: &str, repository: &str, children: Vec<SessionNode>) -> SessionNode {
        SessionNode {
            id: SessionId::new(),
            title: title.into(),
            status: Status::Idle,
            background: 0,
            attention: false,
            delegated: false,
            scope_label: repository.into(),
            backend: "claude".into(),
            orchestrator: false,
            usage: None,
            first_prompt: String::new(),
            skill: None,
            active_at: 0,
            expanded: false,
            children,
            archived: None,
            step: None,
            review_waiting: false,
            awaits_review: false,
            unread: false,
        }
    }

    /// A session row of the whole project, titled `title`, that stands at `status`.
    fn with_status(title: &str, status: Status) -> SessionNode {
        SessionNode {
            status,
            ..node(title, "", Vec::new())
        }
    }

    /// A tree with one project per `(name, sessions)`.
    fn tree(projects: Vec<(&str, Vec<SessionNode>)>) -> TreeModel {
        let projects = projects
            .into_iter()
            .map(|(name, sessions)| ProjectNode {
                id: ProjectId::new(),
                name: name.into(),
                root: at(PathBuf::from("/work").join(name)),
                instruction_files: Vec::new(),
                host: None,
                sessions,
                archived: Vec::new(),
                repositories: Vec::new(),
                repository_count: 0,
                cleaning: false,
                fold: partitur_core::Fold::Open,
            })
            .collect();
        TreeModel {
            projects,
            opening: Vec::new(),
        }
    }

    /// The sessions the panel lists for `query`, top to bottom.
    fn matches(tree: &TreeModel, query: &str, include_archived: bool) -> Vec<JumpEntry> {
        JumpModel::build(tree, query, include_archived).entries
    }

    /// The project `shop-app` with an orchestrator, its two children and the session spawned
    /// from one of them, and the project `taffle` with one session.
    fn shop_and_taffle() -> TreeModel {
        let migration = node("Write the migration", "backend", Vec::new());
        let api = node("Gift card API", "backend", vec![migration]);
        let form = node("Redeem form", "frontend", Vec::new());
        tree(vec![
            (
                "shop-app",
                vec![node("Add gift cards", "", vec![api, form])],
            ),
            ("taffle", vec![node("Rename config keys", "", Vec::new())]),
        ])
    }

    /// The orchestrator of [`orchestrated`] (titled `untitled`) with its child `API
    /// endpoint`, a second project with one session, which is returned, and the panel open.
    /// The second project's folder must outlive the state.
    fn open_panel() -> (Orchestrated, SessionId, TempDir) {
        let dir = TempDir::new().unwrap();
        let mut fixture = orchestrated();
        let project = partitur_core::testing::open_project(
            &mut fixture.state.app,
            &fixture.files,
            dir.path(),
        )
        .unwrap();
        let other = fixture
            .state
            .app
            .new_session(project, Scope::Project)
            .unwrap();
        // Creating the session made it the current one; the orchestrator is where the user is.
        fixture
            .state
            .app
            .select_session(fixture.orchestrator.clone())
            .unwrap();
        apply(&mut fixture.state, [JumpMessage::Open]);
        (fixture, other, dir)
    }

    /// Feeds the messages through the application's `update`, dropping the tasks: the
    /// simulator cannot run them.
    fn apply(state: &mut State, messages: impl IntoIterator<Item = JumpMessage>) {
        for message in messages {
            let _task = update_app(state, Message::Jump(message));
        }
    }

    /// Presses the bare `keys` one after the other.
    fn press_keys(state: &mut State, keys: impl IntoIterator<Item = BareKey>) {
        for key in keys {
            let _task = update_app(state, Message::Key(key));
        }
    }

    /// The row of `session` in the open panel.
    fn row_id(session: &SessionId) -> Id {
        Id::from(format!("jump-{session}"))
    }

    #[test]
    fn a_row_shows_the_background_tasks_a_session_runs_after_its_turn() {
        let mut fixture = orchestrated();
        let child = fixture.child.clone();
        crate::test_support::deliver(
            &mut fixture.state,
            partitur_core::BackendEvent::Update {
                session: child.clone(),
                update: partitur_core::AgentUpdate::RunningBackground(1),
            },
        );
        crate::test_support::end_turn(&mut fixture.state, &child);
        apply(&mut fixture.state, [JumpMessage::Open]);

        let mut ui = simulator(window(&fixture.state));
        let row = ui.find(row_id(&child)).unwrap().bounds();
        let pill = ui
            .find(
                move |candidate: iced_test::selector::Candidate<'_>| match candidate {
                    iced_test::selector::Candidate::Text {
                        content, bounds, ..
                    } if content == "1 background task" && row.contains(bounds.center()) => {
                        Some(())
                    }
                    _ => None,
                },
            )
            .is_ok();
        assert!(pill);
    }

    #[test]
    fn a_row_of_an_unread_session_shows_a_dot() {
        let (mut fixture, other, _dir) = open_panel();
        fixture
            .state
            .app
            .record(
                &other,
                &partitur_core::TranscriptRecord::AgentText("done".into()),
            )
            .unwrap();

        let mut ui = simulator(window(&fixture.state));

        ui.find(Id::from(format!("jump-unread-{other}"))).unwrap();
        let orchestrator = fixture.orchestrator.clone();
        assert!(
            ui.find(Id::from(format!("jump-unread-{orchestrator}")))
                .is_err()
        );
    }

    #[test]
    fn a_row_of_a_child_at_its_gate_says_it_waits_for_its_orchestrator() {
        let mut fixture = orchestrated();
        let child = fixture.child.clone();
        crate::test_support::end_at_the_design(&mut fixture.state, &child);
        apply(&mut fixture.state, [JumpMessage::Open]);

        let mut ui = simulator(window(&fixture.state));
        let row = ui.find(row_id(&child)).unwrap().bounds();
        let within = |ui: &mut simulate::Simulator<'_, Message>, label: &'static str| {
            ui.find(
                move |candidate: iced_test::selector::Candidate<'_>| match candidate {
                    iced_test::selector::Candidate::Text {
                        content, bounds, ..
                    } if content == label && row.contains(bounds.center()) => Some(()),
                    _ => None,
                },
            )
            .is_ok()
        };
        assert!(within(&mut ui, "waits for orchestrator"));
        assert!(!within(&mut ui, "asks you"));
    }

    #[test]
    fn the_toolbar_button_asks_for_the_panel_and_opening_shows_it() {
        let mut fixture = orchestrated();
        let state = &mut fixture.state;
        assert_eq!(state.jump, None);

        let mut ui = simulator(window(state));
        assert!(ui.find(Id::new(QUERY)).is_err());
        ui.click("Search sessions").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();

        assert_eq!(messages, [Message::Jump(JumpMessage::Open)]);
        apply(state, [JumpMessage::Open]);
        assert_eq!(state.jump, Some(JumpState::default()));
        let mut ui = simulator(window(state));
        ui.find(Id::new(QUERY)).unwrap();
        ui.find(row_id(&fixture.orchestrator)).unwrap();
        ui.find(row_id(&fixture.child)).unwrap();
    }

    #[test]
    fn the_toolbar_names_ctrl_f() {
        let fixture = orchestrated();

        let mut ui = simulator(window(&fixture.state));

        ui.find(badge::command_shortcut("F")).unwrap();
        assert!(ui.find(badge::command_shortcut("K")).is_err());
        assert!(ui.find("Jump to session").is_err());
        ui.click("Search sessions").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(messages, [Message::Jump(JumpMessage::Open)]);
    }

    #[test]
    fn the_empty_field_says_what_it_searches() {
        let (fixture, _other, _dir) = open_panel();

        let mut ui = simulator(window(&fixture.state));

        ui.find("Search sessions…").unwrap();
    }

    #[test]
    fn asking_again_keeps_what_the_open_panel_holds() {
        let (mut fixture, _other, _dir) = open_panel();
        let state = &mut fixture.state;
        apply(state, [JumpMessage::Query("untit".into())]);
        press_keys(state, [BareKey::ArrowDown]);
        let held = state.jump.clone();

        apply(state, [JumpMessage::Open]);

        assert_eq!(state.jump, held);
        assert_eq!(held.unwrap().highlight, 1);
    }

    #[test]
    fn a_row_names_the_session_its_project_and_its_parent() {
        let (fixture, _other, _dir) = open_panel();
        let tree = fixture.state.app.tree();
        let project = tree.projects[0].name.clone();

        let mut ui = simulator(window(&fixture.state));

        ui.find("API endpoint").unwrap();
        ui.find(format!("{project} › untitled").as_str()).unwrap();
        ui.find(project.as_str()).unwrap();
        // Both sessions of the fixture are running.
        ui.find("running").unwrap();
    }

    #[test]
    fn escape_closes_the_panel() {
        let (mut fixture, _other, _dir) = open_panel();

        press_keys(&mut fixture.state, [BareKey::Escape]);

        assert_eq!(fixture.state.jump, None);
        let mut ui = simulator(window(&fixture.state));
        assert!(ui.find(Id::new(QUERY)).is_err());
    }

    #[test]
    fn a_click_on_the_backdrop_closes_the_panel_and_one_on_the_card_does_not() {
        let (mut fixture, _other, _dir) = open_panel();
        apply(&mut fixture.state, [JumpMessage::Query("%%".into())]);

        let mut ui = simulator(window(&fixture.state));
        ui.click("No session matches").unwrap();
        assert_eq!(ui.into_messages().count(), 0);

        let mut ui = simulator(window(&fixture.state));
        ui.point_at(Point::new(20.0, 600.0));
        let _ = ui.simulate(simulate::click());
        let messages: Vec<Message> = ui.into_messages().collect();

        assert_eq!(messages, [Message::Jump(JumpMessage::Close)]);
        apply(&mut fixture.state, [JumpMessage::Close]);
        assert_eq!(fixture.state.jump, None);
    }

    #[test]
    fn the_page_under_the_panel_takes_no_clicks() {
        let (fixture, _other, _dir) = open_panel();

        let mut ui = simulator(window(&fixture.state));
        ui.click("Session").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();

        // The toolbar stays out from under the backdrop, but its tabs do nothing.
        assert_eq!(messages, []);
    }

    #[test]
    fn typing_filters_the_list_and_starts_over_at_the_first_match() {
        let (mut fixture, other, _dir) = open_panel();
        let state = &mut fixture.state;
        press_keys(state, [BareKey::ArrowDown, BareKey::ArrowDown]);
        assert_eq!(state.jump.as_ref().unwrap().highlight, 2);

        let mut ui = simulator(window(state));
        ui.click(Id::new(QUERY)).unwrap();
        let _ = ui.typewrite("e");
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(messages, [Message::Jump(JumpMessage::Query("e".into()))]);

        apply(state, [JumpMessage::Query("endpoint".into())]);

        let panel = state.jump.as_ref().unwrap();
        assert_eq!(panel.query, "endpoint");
        assert_eq!(panel.highlight, 0);
        assert_eq!(panel.held, None);
        assert!(!panel.include_archived);
        let mut ui = simulator(window(state));
        ui.find(row_id(&fixture.child)).unwrap();
        assert!(ui.find(row_id(&fixture.orchestrator)).is_err());
        assert!(ui.find(row_id(&other)).is_err());
        assert!(ui.find("No session matches").is_err());
    }

    #[test]
    fn a_query_nothing_matches_says_so() {
        let (mut fixture, _other, _dir) = open_panel();

        // Too short to search the conversations, so nothing is pending, and no title, project
        // folder (a temporary one, named with letters and digits) or repository holds a `%`.
        apply(&mut fixture.state, [JumpMessage::Query("%%".into())]);

        let mut ui = simulator(window(&fixture.state));
        ui.find("No session matches").unwrap();
        assert!(ui.find(row_id(&fixture.child)).is_err());
    }

    #[test]
    fn the_arrow_keys_move_the_highlight_and_stop_at_both_ends() {
        let (mut fixture, _other, _dir) = open_panel();
        let state = &mut fixture.state;
        let mut highlight_after = |key| {
            press_keys(state, [key]);
            state.jump.as_ref().unwrap().highlight
        };

        // Three sessions are listed.
        assert_eq!(highlight_after(BareKey::ArrowUp), 0);
        assert_eq!(highlight_after(BareKey::ArrowDown), 1);
        assert_eq!(highlight_after(BareKey::ArrowDown), 2);
        assert_eq!(highlight_after(BareKey::ArrowDown), 2);
        assert_eq!(highlight_after(BareKey::ArrowUp), 1);

        // With one match left, there is nowhere to go.
        apply(state, [JumpMessage::Query("endpoint".into())]);
        press_keys(state, [BareKey::ArrowDown]);
        assert_eq!(state.jump.as_ref().unwrap().highlight, 0);
        apply(state, [JumpMessage::Query("zzz".into())]);
        press_keys(state, [BareKey::ArrowDown]);
        assert_eq!(state.jump.as_ref().unwrap().highlight, 0);
    }

    #[test]
    fn the_highlight_stays_on_its_session_when_the_list_reorders() {
        let sessions = vec![
            with_status("first", Status::Idle),
            with_status("second", Status::Idle),
            with_status("third", Status::Idle),
        ];
        let second = sessions[1].id.clone();
        let mut tree = tree(vec![("work", sessions)]);
        let panel = JumpState {
            highlight: 1,
            held: Some(second),
            ..JumpState::default()
        };
        assert_eq!(panel.position(&matches(&tree, "", false)), 1);

        // The third session starts waiting and moves to the top, pushing the second down.
        tree.projects[0].sessions[2].status = Status::WaitingForYou;

        assert_eq!(panel.position(&matches(&tree, "", false)), 2);
    }

    #[test]
    fn a_highlight_whose_session_left_the_list_keeps_its_row_within_the_list() {
        let tree = shop_and_taffle();
        let panel = JumpState {
            highlight: 3,
            held: Some(SessionId::new()),
            ..JumpState::default()
        };

        assert_eq!(panel.position(&matches(&tree, "", false)), 3);
        assert_eq!(panel.position(&matches(&tree, "taffle", false)), 0);
        assert_eq!(panel.position(&[]), 0);
    }

    #[test]
    fn the_arrow_keys_hold_the_session_they_move_to() {
        let (mut fixture, _other, _dir) = open_panel();
        let state = &mut fixture.state;

        press_keys(state, [BareKey::ArrowDown, BareKey::ArrowDown]);
        assert_eq!(
            state.jump.as_ref().unwrap().held,
            Some(listed(state)[2].clone())
        );
        press_keys(state, [BareKey::ArrowUp]);
        assert_eq!(
            state.jump.as_ref().unwrap().held,
            Some(listed(state)[1].clone())
        );

        apply(state, [JumpMessage::IncludeArchived(true)]);
        assert_eq!(state.jump.as_ref().unwrap().held, None);
    }

    #[test]
    fn enter_opens_the_highlighted_session_on_the_session_tab() {
        let (mut fixture, _other, _dir) = open_panel();
        let state = &mut fixture.state;
        assert_eq!(state.tab, Tab::Projects);
        assert_eq!(state.app.current_session(), Some(fixture.orchestrator));

        press_keys(state, [BareKey::ArrowDown, BareKey::Enter]);

        assert_eq!(state.app.current_session(), Some(fixture.child.clone()));
        assert_eq!(state.tab, Tab::Session);
        assert_eq!(state.projects.cursor, Some(fixture.child));
        assert_eq!(state.jump, None);
        assert_eq!(state.error, None);
    }

    #[test]
    fn enter_in_the_search_field_asks_for_the_highlighted_session() {
        let (fixture, _other, _dir) = open_panel();

        let mut ui = simulator(window(&fixture.state));
        ui.click(Id::new(QUERY)).unwrap();
        let _ = ui.tap_key(key::Named::Enter);
        let messages: Vec<Message> = ui.into_messages().collect();

        assert_eq!(messages, [Message::Jump(JumpMessage::OpenHighlighted)]);
    }

    #[test]
    fn enter_without_a_match_keeps_the_panel_open() {
        let (mut fixture, _other, _dir) = open_panel();
        let state = &mut fixture.state;
        apply(state, [JumpMessage::Query("zzz".into())]);

        press_keys(state, [BareKey::Enter]);

        assert!(state.jump.is_some());
        assert_eq!(state.tab, Tab::Projects);
        assert_eq!(state.app.current_session(), Some(fixture.orchestrator));
    }

    #[test]
    fn clicking_a_row_opens_its_session() {
        let (mut fixture, other, _dir) = open_panel();
        let state = &mut fixture.state;

        let mut ui = simulator(window(state));
        ui.click(row_id(&other)).unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();

        assert_eq!(messages, [Message::Jump(JumpMessage::Pick(other.clone()))]);
        apply(state, [JumpMessage::Pick(other.clone())]);
        assert_eq!(state.app.current_session(), Some(other));
        assert_eq!(state.tab, Tab::Session);
        assert_eq!(state.jump, None);
    }

    #[test]
    fn the_page_under_the_panel_takes_no_keys() {
        let (mut fixture, _other, _dir) = open_panel();
        let state = &mut fixture.state;
        state.projects.cursor = Some(fixture.orchestrator.clone());
        let sessions = |state: &State| matches(&state.app.tree(), "", false).len();
        let before = sessions(state);

        press_keys(
            state,
            [
                BareKey::ArrowDown,
                BareKey::ArrowUp,
                BareKey::ArrowDown,
                BareKey::Tab,
                BareKey::N,
            ],
        );

        // The tree's cursor stayed, the tab did not change and no session was started; the
        // arrows moved the panel's highlight instead.
        assert_eq!(state.projects.cursor, Some(fixture.orchestrator));
        assert_eq!(state.tab, Tab::Projects);
        assert_eq!(sessions(state), before);
        assert_eq!(state.jump.as_ref().unwrap().highlight, 1);
    }

    #[test]
    fn a_closed_panel_ignores_what_was_meant_for_an_open_one() {
        let mut fixture = orchestrated();
        let state = &mut fixture.state;

        apply(
            state,
            [
                JumpMessage::Query("api".into()),
                JumpMessage::HighlightNext,
                JumpMessage::HighlightPrevious,
                JumpMessage::OpenHighlighted,
                JumpMessage::Pick(fixture.child.clone()),
                JumpMessage::Close,
            ],
        );

        assert_eq!(state.jump, None);
        assert_eq!(state.tab, Tab::Projects);
        assert_eq!(state.app.current_session(), Some(fixture.orchestrator));
    }

    /// [`open_panel`] with the orchestrator, and its child with it, archived.
    fn open_panel_with_archived() -> (Orchestrated, SessionId, TempDir) {
        let (mut fixture, other, dir) = open_panel();
        fixture
            .state
            .app
            .archive(fixture.orchestrator.clone())
            .unwrap();
        (fixture, other, dir)
    }

    /// The ids of the sessions the open panel of `state` lists, top to bottom.
    fn listed(state: &State) -> Vec<SessionId> {
        let panel = state.jump.as_ref().unwrap();
        SearchModel::build(
            &state.app.tree(),
            &panel.query,
            panel.include_archived,
            &panel.hits,
        )
        .entries()
        .map(|target| target.id.clone())
        .collect()
    }

    #[test]
    fn archived_sessions_are_not_jump_targets_by_default() {
        let (fixture, other, _dir) = open_panel_with_archived();

        assert_eq!(listed(&fixture.state), [other]);
        let mut ui = simulator(window(&fixture.state));
        assert!(ui.find(row_id(&fixture.orchestrator)).is_err());
    }

    #[test]
    fn include_archived_lists_them_after_the_live_ones_with_their_date() {
        let (mut fixture, other, _dir) = open_panel_with_archived();
        {
            let mut ui = simulator(window(&fixture.state));
            ui.click(Id::new("jump-include-archived")).unwrap();
            let messages: Vec<Message> = ui.into_messages().collect();
            assert_eq!(
                messages,
                [Message::Jump(JumpMessage::IncludeArchived(true))]
            );
        }

        apply(&mut fixture.state, [JumpMessage::IncludeArchived(true)]);

        assert_eq!(
            listed(&fixture.state),
            [other, fixture.orchestrator.clone(), fixture.child.clone()]
        );
        let mark = fixture.state.app.tree().projects[0].archived[0]
            .archived
            .unwrap();
        let date = format!("archived {}", partitur_core::day_month(mark.at));
        let mut ui = simulator(window(&fixture.state));
        let row = ui.find(row_id(&fixture.orchestrator)).unwrap().bounds();
        let shown = ui
            .find(
                move |candidate: iced_test::selector::Candidate<'_>| match candidate {
                    iced_test::selector::Candidate::Text {
                        content, bounds, ..
                    } if content == date && row.contains(bounds.center()) => Some(()),
                    _ => None,
                },
            )
            .is_ok();
        assert!(shown);
    }

    #[test]
    fn typing_keeps_the_archived_toggle_and_a_new_panel_starts_without_it() {
        let (mut fixture, _other, _dir) = open_panel_with_archived();
        apply(
            &mut fixture.state,
            [
                JumpMessage::IncludeArchived(true),
                JumpMessage::HighlightNext,
                JumpMessage::Query("API".into()),
            ],
        );

        assert_eq!(listed(&fixture.state), [fixture.child.clone()]);
        assert_eq!(fixture.state.jump.as_ref().unwrap().highlight, 0);

        apply(&mut fixture.state, [JumpMessage::Close, JumpMessage::Open]);
        assert!(!fixture.state.jump.as_ref().unwrap().include_archived);
    }

    #[test]
    fn toggling_starts_over_at_the_first_row() {
        let (mut fixture, _other, _dir) = open_panel_with_archived();
        apply(
            &mut fixture.state,
            [
                JumpMessage::IncludeArchived(true),
                JumpMessage::HighlightNext,
                JumpMessage::HighlightNext,
            ],
        );
        assert_eq!(fixture.state.jump.as_ref().unwrap().highlight, 2);

        apply(&mut fixture.state, [JumpMessage::IncludeArchived(false)]);

        assert_eq!(fixture.state.jump.as_ref().unwrap().highlight, 0);
    }

    #[test]
    fn picking_an_archived_match_opens_it_read_only() {
        let (mut fixture, _other, _dir) = open_panel_with_archived();
        apply(
            &mut fixture.state,
            [
                JumpMessage::IncludeArchived(true),
                JumpMessage::Pick(fixture.orchestrator.clone()),
            ],
        );

        assert_eq!(fixture.state.jump, None);
        assert_eq!(fixture.state.tab, Tab::Session);
        assert_eq!(
            fixture.state.app.current_session(),
            Some(fixture.orchestrator.clone())
        );
        assert!(fixture.state.app.session_view().unwrap().archived.is_some());
    }

    /// A hit for `session` whose best match, a phrase in a prompt, reads `snippet`.
    fn hit(session: &SessionId, snippet: &str) -> SearchHit {
        SearchHit {
            session: session.clone(),
            rank: HitRank {
                tier: MatchTier::Phrase,
                typos: false,
                in_prompt: true,
            },
            snippet: snippet.into(),
        }
    }

    /// The request the open panel of `state` sent last.
    fn latest(state: &State) -> SearchRequestId {
        state.jump.as_ref().unwrap().request.unwrap()
    }

    /// Feeds the answer `hits` to `request` through the application's `update`.
    fn answer(state: &mut State, request: SearchRequestId, hits: Vec<SearchHit>) {
        let _task = update_app(state, Message::Search(SearchEvent::Found { request, hits }));
    }

    /// Whether the window of `state` shows the text `label` inside the row of `session`.
    fn shown_in_row(state: &State, session: &SessionId, label: &str) -> bool {
        let mut ui = simulator(window(state));
        let Ok(row) = ui.find(row_id(session)) else {
            return false;
        };
        let row = row.bounds();
        let label = label.to_owned();
        ui.find(
            move |candidate: iced_test::selector::Candidate<'_>| match candidate {
                iced_test::selector::Candidate::Text {
                    content, bounds, ..
                } if content == label && row.contains(bounds.center()) => Some(()),
                _ => None,
            },
        )
        .is_ok()
    }

    /// Whether the window of `state` shows the text `label`.
    fn shows(state: &State, label: &str) -> bool {
        crate::test_support::shown(&mut simulator(window(state)), label) > 0
    }

    #[test]
    fn typing_three_characters_asks_the_search_port() {
        let (mut fixture, other, _dir) = open_panel();

        apply(&mut fixture.state, [JumpMessage::Query("ng".into())]);
        assert!(fixture.search.requests().is_empty());
        assert_eq!(fixture.state.jump.as_ref().unwrap().request, None);

        apply(&mut fixture.state, [JumpMessage::Query("ngi".into())]);

        let requests = fixture.search.requests();
        assert_eq!(requests.len(), 1);
        let (request, query, scopes) = &requests[0];
        assert_eq!(*request, latest(&fixture.state));
        assert_eq!(query, "ngi");
        assert_eq!(scopes, &search_scopes(&fixture.state.app.tree(), false));
        let sessions: Vec<&SessionId> = scopes.iter().map(|scope| &scope.session).collect();
        assert_eq!(sessions.len(), 3);
        for session in [&fixture.orchestrator, &fixture.child, &other] {
            assert!(sessions.contains(&session));
        }
    }

    #[test]
    fn every_request_has_a_new_id() {
        let (mut fixture, _other, _dir) = open_panel();

        apply(
            &mut fixture.state,
            [
                JumpMessage::Query("ngi".into()),
                JumpMessage::Query("ngin".into()),
            ],
        );

        let requests = fixture.search.requests();
        assert_eq!(requests.len(), 2);
        assert_ne!(requests[0].0, requests[1].0);
        assert_eq!(requests[1].0, latest(&fixture.state));
    }

    #[test]
    fn include_archived_searches_archived_sessions_too() {
        let (mut fixture, other, _dir) = open_panel_with_archived();
        apply(&mut fixture.state, [JumpMessage::Query("nginx".into())]);

        apply(&mut fixture.state, [JumpMessage::IncludeArchived(true)]);

        let requests = fixture.search.requests();
        assert_eq!(requests.len(), 2);
        let sessions = |index: usize| -> Vec<SessionId> {
            requests[index]
                .2
                .iter()
                .map(|scope| scope.session.clone())
                .collect()
        };
        assert_eq!(sessions(0), std::slice::from_ref(&other));
        assert_eq!(requests[1].1, "nginx");
        let archived = sessions(1);
        assert_eq!(archived.len(), 3);
        for session in [&other, &fixture.orchestrator, &fixture.child] {
            assert!(archived.contains(session));
        }
        assert_eq!(requests[1].0, latest(&fixture.state));
    }

    #[test]
    fn a_short_query_forgets_the_last_search() {
        let (mut fixture, _other, _dir) = open_panel();
        apply(&mut fixture.state, [JumpMessage::Query("nginx".into())]);
        let request = latest(&fixture.state);
        answer(
            &mut fixture.state,
            request,
            vec![hit(&fixture.child, "set up nginx")],
        );

        apply(&mut fixture.state, [JumpMessage::Query("ng".into())]);

        let panel = fixture.state.jump.as_ref().unwrap();
        assert_eq!(panel.request, None);
        assert!(panel.hits.is_empty());
        assert!(!panel.answered);
        assert!(!shows(&fixture.state, "Found in conversation"));
        assert_eq!(fixture.search.requests().len(), 1);
    }

    #[test]
    fn searching_shows_until_the_first_answer() {
        let (mut fixture, _other, _dir) = open_panel();

        apply(&mut fixture.state, [JumpMessage::Query("nginx".into())]);

        assert!(shows(&fixture.state, "Searching…"));
        assert!(shows(&fixture.state, "Found in conversation"));
        // A search is pending, so it is too early to say nothing matches.
        assert!(!shows(&fixture.state, "No session matches"));

        let request = latest(&fixture.state);
        answer(
            &mut fixture.state,
            request,
            vec![hit(&fixture.child, "set up nginx")],
        );

        assert!(!shows(&fixture.state, "Searching…"));
    }

    #[test]
    fn found_rows_show_their_snippet_under_the_heading() {
        let (mut fixture, _other, _dir) = open_panel();
        apply(&mut fixture.state, [JumpMessage::Query("nginx".into())]);
        let request = latest(&fixture.state);

        answer(
            &mut fixture.state,
            request,
            vec![hit(&fixture.child, "…we put nginx in front of it…")],
        );

        let mut ui = simulator(window(&fixture.state));
        let heading = ui.find("Found in conversation").unwrap().bounds();
        let row = ui.find(row_id(&fixture.child)).unwrap().bounds();
        assert!(heading.y + heading.height <= row.y, "{heading:?} {row:?}");
        assert!(shown_in_row(
            &fixture.state,
            &fixture.child,
            "…we put nginx in front of it…"
        ));
        assert!(shown_in_row(&fixture.state, &fixture.child, "API endpoint"));
        assert!(!shows(&fixture.state, "No session matches"));
    }

    #[test]
    fn a_title_row_shows_the_snippet_of_its_own_hit() {
        let (mut fixture, _other, _dir) = open_panel();
        apply(&mut fixture.state, [JumpMessage::Query("endpoint".into())]);
        let request = latest(&fixture.state);

        answer(
            &mut fixture.state,
            request,
            vec![hit(&fixture.child, "the endpoint returns 404")],
        );

        assert!(shown_in_row(
            &fixture.state,
            &fixture.child,
            "the endpoint returns 404"
        ));
        // The only hit is on a title row: nothing is listed under the heading, and the search
        // did find something.
        assert!(!shows(&fixture.state, "Found in conversation"));
        assert!(!shows(&fixture.state, "Nothing found in conversations"));
    }

    #[test]
    fn an_older_answer_is_ignored() {
        let (mut fixture, _other, _dir) = open_panel();
        apply(&mut fixture.state, [JumpMessage::Query("ngin".into())]);
        let first = latest(&fixture.state);
        apply(&mut fixture.state, [JumpMessage::Query("nginx".into())]);
        let second = latest(&fixture.state);

        answer(
            &mut fixture.state,
            first,
            vec![hit(&fixture.child, "set up ngin")],
        );

        assert!(fixture.state.jump.as_ref().unwrap().hits.is_empty());
        assert!(
            simulator(window(&fixture.state))
                .find(row_id(&fixture.child))
                .is_err()
        );
        assert!(shows(&fixture.state, "Searching…"));

        answer(
            &mut fixture.state,
            second,
            vec![hit(&fixture.child, "set up nginx")],
        );

        assert!(shown_in_row(&fixture.state, &fixture.child, "set up nginx"));
    }

    #[test]
    fn an_answer_to_a_closed_panel_is_dropped() {
        let (mut fixture, _other, _dir) = open_panel();
        apply(&mut fixture.state, [JumpMessage::Query("nginx".into())]);
        let request = latest(&fixture.state);
        apply(&mut fixture.state, [JumpMessage::Close]);

        answer(
            &mut fixture.state,
            request,
            vec![hit(&fixture.child, "set up nginx")],
        );

        assert_eq!(fixture.state.jump, None);
        apply(&mut fixture.state, [JumpMessage::Open]);
        assert_eq!(fixture.state.jump, Some(JumpState::default()));
    }

    #[test]
    fn the_previous_hits_stay_while_a_new_search_runs() {
        let (mut fixture, _other, _dir) = open_panel();
        apply(&mut fixture.state, [JumpMessage::Query("nginx".into())]);
        let request = latest(&fixture.state);
        answer(
            &mut fixture.state,
            request,
            vec![hit(&fixture.child, "set up nginx")],
        );

        apply(&mut fixture.state, [JumpMessage::Query("nginx c".into())]);

        assert_ne!(latest(&fixture.state), request);
        assert!(shown_in_row(&fixture.state, &fixture.child, "set up nginx"));
        assert!(!shows(&fixture.state, "Searching…"));
    }

    #[test]
    fn nothing_found_says_so() {
        let (mut fixture, _other, _dir) = open_panel();
        apply(&mut fixture.state, [JumpMessage::Query("nginx".into())]);
        let request = latest(&fixture.state);

        answer(&mut fixture.state, request, Vec::new());

        assert!(shows(&fixture.state, "Nothing found in conversations"));
        assert!(!shows(&fixture.state, "Searching…"));
        // The conversation part says it for both parts.
        assert!(!shows(&fixture.state, "No session matches"));
    }

    #[test]
    fn a_longer_query_after_an_empty_answer_does_not_flicker() {
        let (mut fixture, _other, _dir) = open_panel();
        apply(&mut fixture.state, [JumpMessage::Query("xyzq".into())]);
        let request = latest(&fixture.state);
        answer(&mut fixture.state, request, Vec::new());

        apply(&mut fixture.state, [JumpMessage::Query("xyzqr".into())]);

        assert_ne!(latest(&fixture.state), request);
        assert!(shows(&fixture.state, "Nothing found in conversations"));
        assert!(!shows(&fixture.state, "Searching…"));
    }

    #[test]
    fn searching_shows_again_once_the_query_reaches_three_characters_anew() {
        let (mut fixture, _other, _dir) = open_panel();
        apply(&mut fixture.state, [JumpMessage::Query("xyz".into())]);
        let request = latest(&fixture.state);
        answer(&mut fixture.state, request, Vec::new());

        apply(
            &mut fixture.state,
            [
                JumpMessage::Query("xy".into()),
                JumpMessage::Query("xyw".into()),
            ],
        );

        assert!(shows(&fixture.state, "Searching…"));
        assert!(!shows(&fixture.state, "Nothing found in conversations"));
    }

    #[test]
    fn still_indexing_shows_until_the_store_reports_it() {
        let (mut fixture, _other, _dir) = open_panel();
        assert!(!shows(&fixture.state, "Still indexing older sessions…"));
        apply(&mut fixture.state, [JumpMessage::Query("nginx".into())]);

        assert!(shows(&fixture.state, "Still indexing older sessions…"));

        let _task = update_app(
            &mut fixture.state,
            Message::Store(partitur_core::StoreEvent::SearchIndexed),
        );

        assert!(!shows(&fixture.state, "Still indexing older sessions…"));
    }

    #[test]
    fn the_query_is_sent_again_once_the_store_has_indexed_every_session() {
        let (mut fixture, _other, _dir) = open_panel();
        apply(&mut fixture.state, [JumpMessage::Query("nginx".into())]);
        let first = latest(&fixture.state);
        answer(
            &mut fixture.state,
            first,
            vec![hit(&fixture.child, "set up nginx")],
        );

        let _task = update_app(
            &mut fixture.state,
            Message::Store(partitur_core::StoreEvent::SearchIndexed),
        );

        let requests = fixture.search.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].0, latest(&fixture.state));
        assert_ne!(requests[1].0, first);
        assert_eq!(requests[1].1, "nginx");
        // The last answer stays while the new one runs.
        assert!(shown_in_row(&fixture.state, &fixture.child, "set up nginx"));
        assert!(!shows(&fixture.state, "Searching…"));
    }

    #[test]
    fn indexing_sends_nothing_without_a_search_of_the_conversations() {
        let (mut fixture, _other, _dir) = open_panel();
        apply(&mut fixture.state, [JumpMessage::Query("ng".into())]);

        let _task = update_app(
            &mut fixture.state,
            Message::Store(partitur_core::StoreEvent::SearchIndexed),
        );
        apply(&mut fixture.state, [JumpMessage::Close]);
        let _task = update_app(
            &mut fixture.state,
            Message::Store(partitur_core::StoreEvent::SearchIndexed),
        );

        assert!(fixture.search.requests().is_empty());
    }

    #[test]
    fn the_arrow_keys_walk_into_the_found_part_and_enter_opens_it() {
        let (mut fixture, other, _dir) = open_panel();
        let state = &mut fixture.state;
        apply(state, [JumpMessage::Query("endpoint".into())]);
        let request = latest(state);
        answer(state, request, vec![hit(&other, "which endpoint to call")]);
        assert_eq!(listed(state), [fixture.child.clone(), other.clone()]);

        press_keys(state, [BareKey::ArrowDown, BareKey::ArrowDown]);
        assert_eq!(state.jump.as_ref().unwrap().highlight, 1);
        assert_eq!(state.jump.as_ref().unwrap().held, Some(other.clone()));
        press_keys(state, [BareKey::Enter]);

        assert_eq!(state.app.current_session(), Some(other));
        assert_eq!(state.tab, Tab::Session);
        assert_eq!(state.jump, None);
    }
}
