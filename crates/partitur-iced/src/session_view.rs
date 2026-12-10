//! The Session tab: the selected session's transcript and the prompt that continues it.
//!
//! Under the breadcrumb row, which names the session and carries its pills (orchestrator,
//! status, a child that asks the user) and how many of its children are done, and under the
//! flow rail of a session that reports a workflow, sits one centered column. A session with children starts it with a strip of cards, one per
//! child, that tell where the child stands and open it. Then comes the transcript, which
//! stays pinned to its end while the agent streams. While the session's history loads in
//! the background, the transcript's place says `Loading…` in the theme's text colour, as an
//! empty tab does; when it could not be read, the same place says so in the theme's error
//! colour, and that selecting the session again retries. Only its rows near the viewport are laid
//! out, which keeps a long session quick to open and to scroll. Those rows stay as they are
//! while a scroll keeps the viewport well inside them, and while the user selects text in
//! the transcript the first of them stays put, so the selection holds. A row below the
//! viewport that turns out taller or shorter than guessed scrolls the transcript along, so
//! the view stays still. While the transcript stands more than a few lines away from its end,
//! a `Latest` button sits at its bottom right and scrolls it back there; only the button takes
//! the pointer, so the wheel beside it still scrolls the transcript. A copy button in the
//! transcript writes its text to the clipboard and reads `Copied` until 1.5 s have passed,
//! which a tick checks every 250 ms while something is copied. Under it sits the composer.
//! Each session has a composer of its own
//! (see `composer`): switching sessions shows that session's prompt and attachments with the
//! cursor where it was left, and a paste or a file dialog that finishes after a switch lands
//! in the session it was started in. Each change of a draft is handed to the core [`App`],
//! which saves the drafts once their edits have been quiet for [`DRAFT_QUIET`] and keeps them
//! across restarts. The composer
//! lists the files attached to the next prompt as chips; files dropped on the window are
//! attached to the shown session's composer as the attach button does, and the Session tab
//! shows. `Ctrl V` in the prompt box attaches
//! copied files, and saves a copied image as a PNG in the `pasted` folder of the session's
//! attachment folder, so a draft keeps it across restarts, and attaches it, with a
//! `pasting…` chip while it saves; other copied text goes into the prompt (see [`paste`]). A prompt with
//! attachments is not sent at once: its images are copied and previewed in the background
//! (see `prepare`), the session's composer says `sending…` in place of the send button and
//! takes no new input meanwhile, while the other sessions' composers still do (the prompt box still holds the focus and its keys, so none of them
//! reaches the tab's shortcuts), and the prompt goes out when the files are ready. A
//! failure leaves the composer as it was and says why in the error bar; a chip that lands
//! during the send stays for the next prompt. The composer then frames the attach button,
//! the prompt box, the keys that send and break the line, and the send button (the stop button
//! while a turn runs). For a session that Partitur's close interrupted and that waits for no
//! answer of the user (a gate, a question, a review or a proposal), while neither a prompt
//! nor an attachment waits, the send button reads `Resume` and it and `Enter` resume the
//! session. Its last row holds the model, effort and backend pickers, the
//! auto-allow switch, for an orchestrator whose children work a button that stops them
//! and, at the right, how much of its context the session has used. An archived session is
//! read-only: a banner under the breadcrumb says when it was archived and restores it, and
//! the composer is gone. A child that waits for its orchestrator at a gate or with a
//! question says `waits for orchestrator` on its pill and on its card, not `asks you`.
//! A child's permission request that waits for the user is a card in its orchestrator's
//! session too, at the transcript's foot, and is answered there for the child.
//!
//! How each transcript entry is drawn lives in [`entries`]; the card that approves or
//! rejects a proposal of children ([`ProposalDraft`], [`ProposalMessage`]) lives in
//! `proposal`, the card of a question the agent asks ([`QuestionMessage`]) in [`question`],
//! the timeline an orchestrator's transcript becomes once a proposal is decided
//! in `timeline`, which rows are laid out, with the heights they were measured at, in
//! `window`, the run of rows that keeps each row's widget state as the window slides in
//! `rows`, the transcript's rows kept until they change in `row_cache`, and the MCP App
//! widget under a tool call in `widget`.

/// What the transcript's place says while the session's history loads.
const LOADING: &str = "Loading…";

/// What the transcript's place says when the session's history could not be read.
const LOAD_FAILED: &str =
    "This session's history could not be read. Select the session again to retry.";

pub(crate) mod children;
mod composer;
mod entries;
mod prompt_keys;
mod proposal;
pub(crate) mod question;
mod recall;
mod row_cache;
mod rows;
mod settings_proposal;
mod timeline;
mod widget;
mod window;
mod workflow_rows;

pub(crate) use composer::Composer;
pub(crate) use proposal::refresh_checks;
pub use proposal::{ProposalDraft, ProposalMessage};
pub use question::QuestionMessage;
use recall::Recall;
pub use recall::RecallStep;
use row_cache::RowCache;
pub use settings_proposal::{SettingsDraft, SettingsMessage};
pub(crate) use widget::page;
use window::{Heights, Kept};
pub use window::{RowKey, Visible};

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use iced::time::Instant;
use iced::widget::{
    Column, Id, Row, Space, button, column, container, keyed_column, markdown, operation,
    pick_list, row, scrollable, space, stack, text, text_editor, toggler,
};
use iced::{Alignment, Border, Element, Length, Padding, Pixels, Task, Theme};
use partitur_core::{
    App, AppError, BackendId, ChoiceView, ConfigValueId, Entry, PermissionId, PermissionOptionId,
    Prepared, ProposalId, QuestionId, RepositoryId, SessionId, SessionNode, SessionViewModel,
};

use crate::app::{self, Message, State};
use crate::background::off_loop;
use crate::controls::{BackendChoice, Choice, usage_fill, with_chevron};
use crate::ellipsis::keep_start;
use crate::icon::{Icon, icon};
use crate::layout::{FRAME_WIDTH, MARGIN_X};
use crate::markdown_cache::MarkdownCache;
use crate::previews::Previews;
use crate::status_pills::{in_turn, trailing};
use crate::theme::Tokens;
use crate::thumbnails::{THUMB_SIDE, Thumbnails};
use crate::widgets::Widgets;
use crate::{
    badge, breadcrumb, flow_rail, layout, link, paste, prepare, style, theme, tokens_label,
};

/// The id of the prompt box.
pub(crate) const PROMPT: &str = "prompt";

/// The ids of the backend, model and effort pickers and of the auto-allow switch: none of
/// them exposes its text to selectors.
const BACKEND: &str = "backend-picker";
const MODEL: &str = "model";
const EFFORT: &str = "effort";
const AUTO_ALLOW: &str = "auto-allow";

/// The tallest the prompt box grows before it scrolls, in logical pixels.
const PROMPT_MAX_HEIGHT: f32 = 200.0;

/// The space above the transcript, and the smaller one that parts it from the children's
/// strip when there is one.
const TRANSCRIPT_TOP: (f32, f32) = (24.0, 16.0);

/// The most cards of children one line of the strip holds.
const CARDS_PER_LINE: usize = 3;

/// The space between two cards of the strip, side by side and line to line.
const CARD_GAP: f32 = 12.0;

/// What the prompt box of an orchestrator says while one of its proposals is undecided.
const CHANGE_THE_SPLIT: &str = "Change the split, or ask the orchestrator…";

/// What the prompt box of an orchestrator says while its children work.
const STEER: &str = "Steer the orchestrator… (it keeps going while you type)";

/// The prompt box's placeholder for a session that Partitur's close interrupted.
const RESUMES: &str = "Enter resumes, or type a prompt";

/// How far from its end, in logical pixels, the transcript's viewport may stand before the
/// button that scrolls it to its latest entry shows.
const LATEST_SLACK: f32 = 48.0;

/// The label of the button that scrolls the transcript to its latest entry.
pub(crate) const LATEST: &str = "Latest";

/// The id of the container around that button.
const LATEST_ID: &str = "to-latest";

/// How far that button sits from the transcript's bottom right corner, in logical pixels.
const LATEST_INSET: f32 = 16.0;

/// How long a copy button reads `Copied` after its click.
pub(crate) const COPIED_FOR: Duration = Duration::from_millis(1500);

/// The side of the attach button, in logical pixels.
const ATTACH_SIZE: f32 = 24.0;

/// The room a picker keeps around its value: at the left the gap to its label, which its
/// menu's entries keep as well, and above and below what makes the picker easy to hit.
const PICKER_PADDING: Padding = Padding {
    top: 3.0,
    right: 0.0,
    bottom: 3.0,
    left: 6.0,
};

/// How long a draft's edits must have been quiet before it is saved.
pub(crate) const DRAFT_QUIET: Duration = Duration::from_secs(1);

/// How often the Session tab looks whether an unsaved draft has been quiet long enough,
/// while one is unsaved.
pub(crate) const DRAFT_TICK: Duration = Duration::from_millis(250);

/// The folder in a session's attachment folder where images pasted into it are saved.
const PASTED_DIR: &str = "pasted";

/// The width and the height of the bar that shows the context usage, in logical pixels.
const USAGE_BAR: (u16, f32) = (80, 4.0);

/// What the Session tab remembers between frames.
///
/// The prompt and its attachments belong to a session, not to the tab: each session has its
/// own [`Composer`], so switching sessions shows each one's draft.
#[derive(Debug)]
pub struct SessionState {
    /// Every session's composer, by session; made when the session is first written in.
    pub(crate) composers: HashMap<SessionId, Composer>,
    /// The composer shown for a session that has none yet: always empty.
    blank: Composer,
    /// When a draft last changed that is not saved yet, `None` while every draft is saved.
    pub(crate) unsaved_since: Option<Instant>,
    /// Reads the clipboard when the user pastes into the prompt.
    pub(crate) clipboard: paste::Reader,
    /// Where pasted images are saved instead of the `pasted` folder in the attachment folder
    /// of the session pasted into; set by tests only.
    pub(crate) paste_dir: Option<PathBuf>,
    /// The transcript entries the user expanded (thoughts and tool calls), by session and
    /// entry index.
    pub(crate) expanded: HashSet<(SessionId, usize)>,
    /// The runs of consecutive tool calls the user expanded into their list of calls, by
    /// session and the entry index of the run's first call.
    pub(crate) expanded_tools: HashSet<(SessionId, usize)>,
    /// The agent's answers, parsed as Markdown.
    pub(crate) markdown: MarkdownCache,
    /// The decoded previews of the images the prompts were sent with, by file.
    pub(crate) previews: Previews,
    /// The thumbnails of the attached images, by file.
    pub(crate) thumbnails: Thumbnails,
    /// The approval cards' drafts of the undecided proposals, by session and proposal.
    pub(crate) proposals: HashMap<(SessionId, ProposalId), ProposalDraft>,
    /// The settings cards' drafts of the undecided settings proposals, by orchestrator and
    /// proposal.
    pub(crate) settings: HashMap<(SessionId, ProposalId), SettingsDraft>,
    /// The answers typed into the `Other` field of the open questions' cards, by session and
    /// question.
    pub(crate) question_drafts: HashMap<(SessionId, QuestionId), String>,
    /// The transcript's scrollable.
    pub(crate) scroll: Id,
    /// Where the transcript's viewport stands, once its scrollable has reported it.
    pub(crate) visible: Option<Visible>,
    /// The measured extents of the transcript rows that were laid out, per session.
    pub(crate) heights: Heights,
    /// The rows of the current session's transcript, built again only when they change.
    pub(crate) rows: RowCache,
    /// The rows of the current session's transcript that are laid out, kept while they
    /// serve the viewport.
    pub(crate) shown: Option<Kept>,
    /// Whether the user selects text in the transcript, or holds a press that may.
    pub(crate) selecting: bool,
    /// The sent prompt ↑ or ↓ filled into the prompt box, until the user edits it.
    pub(crate) recall: Option<Recall>,
    /// Whether one of the tab's pickers has its menu open, which keeps Escape from stopping
    /// the turn.
    pub(crate) picker_open: bool,
    /// The text a copy button in the transcript copied last and when, until
    /// [`COPIED_FOR`] has passed.
    pub(crate) copied: Option<(String, Instant)>,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            composers: HashMap::new(),
            blank: Composer::default(),
            unsaved_since: None,
            clipboard: paste::system,
            paste_dir: None,
            expanded: HashSet::new(),
            expanded_tools: HashSet::new(),
            markdown: MarkdownCache::default(),
            previews: Previews::default(),
            thumbnails: Thumbnails::default(),
            proposals: HashMap::new(),
            settings: HashMap::new(),
            question_drafts: HashMap::new(),
            scroll: Id::new("transcript"),
            visible: None,
            heights: Heights::default(),
            rows: RowCache::default(),
            shown: None,
            selecting: false,
            recall: None,
            picker_open: false,
            copied: None,
        }
    }
}

/// The composer of `session` in `session_state`. One it has not made yet starts with the
/// draft `app` keeps for the session, the cursor at the text's end.
pub(crate) fn composer_mut<'a>(
    session_state: &'a mut SessionState,
    app: &App,
    session: &SessionId,
) -> &'a mut Composer {
    session_state
        .composers
        .entry(session.clone())
        .or_insert_with(|| {
            app.prompt_draft(session)
                .map_or_else(Composer::default, Composer::from_draft)
        })
}

/// Hands the draft of `session`'s composer to `app` when it differs from the one `app` keeps,
/// and notes that a draft is unsaved; a cursor move or a selection changes nothing.
fn sync_draft(state: &mut State, session: &SessionId) {
    let Some(composer) = state.session.composer(session) else {
        return;
    };
    let draft = composer.draft();
    if state.app.prompt_draft(session).cloned().unwrap_or_default() == draft {
        return;
    }
    if state.app.set_prompt_draft(session, draft).is_ok() {
        state.session.unsaved_since = Some(Instant::now());
    }
}

/// Attaches the file `path`, dropped on the window, to the composer of the `current` session
/// and shows the Session tab, so its chip is seen. Without a current session, for an archived
/// one and while its prompt is being prepared, the drop does nothing.
fn dropped(state: &mut State, current: Option<SessionId>, path: PathBuf) {
    let Some(id) = current else {
        return;
    };
    let archived = state
        .app
        .session_view()
        .is_some_and(|model| model.archived.is_some());
    let composer = composer_mut(&mut state.session, &state.app, &id);
    if archived || composer.sending {
        return;
    }
    composer.attachments.push(path);
    state.tab = app::Tab::Session;
}

/// Saves the drafts once their edits have been quiet for [`DRAFT_QUIET`] at `now`.
fn draft_tick(state: &mut State, now: Instant) {
    let quiet = state
        .session
        .unsaved_since
        .is_some_and(|since| now.saturating_duration_since(since) >= DRAFT_QUIET);
    if quiet {
        state.app.save_prompt_drafts();
        state.session.unsaved_since = None;
    }
}

impl SessionState {
    /// The composer of `session`, `None` while it has none.
    pub(crate) fn composer(&self, session: &SessionId) -> Option<&Composer> {
        self.composers.get(session)
    }

    /// Forgets what the tab remembers about `sessions`, which left the tree: their composers,
    /// expanded entries, approval card drafts, question drafts, parsed answers, image
    /// previews, measured row heights and the rows of their transcripts.
    pub(crate) fn forget(&mut self, sessions: &[SessionId]) {
        self.composers
            .retain(|session, _| !sessions.contains(session));
        self.rows.forget(sessions);
        self.expanded
            .retain(|(session, _)| !sessions.contains(session));
        self.expanded_tools
            .retain(|(session, _)| !sessions.contains(session));
        self.proposals
            .retain(|(session, _), _| !sessions.contains(session));
        self.settings
            .retain(|(session, _), _| !sessions.contains(session));
        self.question_drafts
            .retain(|(session, _), _| !sessions.contains(session));
        self.previews.forget(sessions);
        if self
            .recall
            .as_ref()
            .is_some_and(|recall| sessions.contains(&recall.session))
        {
            self.recall = None;
        }
        for session in sessions {
            self.markdown.forget(session);
            self.heights.forget(session);
        }
    }
}

/// An interaction on the Session tab.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionMessage {
    /// The user edited the prompt.
    Prompt(text_editor::Action),
    /// The user sent the prompt.
    Submit,
    /// The user asked to stop the running turn.
    Stop,
    /// The user pressed ↑ or ↓ in an empty or recalled prompt.
    Recall(RecallStep),
    /// The user asked to attach files; the file dialog opens.
    Attach,
    /// The file dialog opened in this session closed with these files, none when it was
    /// cancelled.
    Attached(SessionId, Vec<PathBuf>),
    /// The user removed the attachment at this position.
    RemoveAttachment(usize),
    /// The user pasted into the prompt; the clipboard is read in the background.
    Paste,
    /// The clipboard held this when the user pasted into this session.
    Pasted(SessionId, paste::Pasted),
    /// An image pasted into this session was saved to this file, or could not be, for this
    /// reason.
    PasteSaved(SessionId, Result<PathBuf, String>),
    /// The window's own clipboard held this text, read for a paste into this session when the
    /// system clipboard yielded nothing.
    PastedText(SessionId, Option<String>),
    /// The files `files` of the prompt `text`, written in `session`, were prepared, or could
    /// not be, for this reason.
    Prepared {
        /// The session the prompt was written in.
        session: SessionId,
        /// The trimmed prompt text.
        text: String,
        /// The attached files the preparation took.
        files: Vec<PathBuf>,
        /// The folder the copies were written to, where a prompt that is not sent has them
        /// removed again.
        dir: PathBuf,
        /// What was prepared, one per file, or why it failed.
        result: Result<Vec<Prepared>, String>,
    },
    /// The user expanded or collapsed the current session's transcript entry at this index.
    ToggleEntry(usize),
    /// The user expanded or collapsed the run of consecutive tool calls whose first call is
    /// the current session's transcript entry at this index.
    ToggleTools(usize),
    /// The user answered a permission request with an option, or cancelled it with `None`.
    AnswerPermission(PermissionId, Option<PermissionOptionId>),
    /// The user answered, in its orchestrator's session, a permission request of the child
    /// with an option, or cancelled it with `None`.
    AnswerChildPermission(SessionId, PermissionId, Option<PermissionOptionId>),
    /// The user switched granting permission requests without asking on or off.
    SetAutoAllow(bool),
    /// The user picked another backend to run the session on.
    SetBackend(BackendId),
    /// The user picked a model.
    SetModel(ConfigValueId),
    /// The user picked a reasoning effort.
    SetEffort(ConfigValueId),
    /// The user clicked a link in an answer.
    LinkClicked(markdown::Uri),
    /// The background answered whether paths the session's answers name exist, each path as
    /// an answer wrote it.
    PathsChecked(SessionId, Vec<(PathBuf, bool)>),
    /// An interaction on the approval card of the current session's proposal.
    Proposal(ProposalId, ProposalMessage),
    /// An interaction on the card of the current session's settings proposal.
    Settings(ProposalId, SettingsMessage),
    /// An interaction on the card of a question the current session asked.
    Question(QuestionId, QuestionMessage),
    /// The user asked to stop the turns of the current session's children.
    StopChildren,
    /// The transcript's viewport moved or changed its size.
    Scrolled(Visible),
    /// A row of the session's transcript was laid out with this extent: its height and the
    /// gap above it. A row below the viewport scrolls the transcript along, so the view
    /// stays still.
    Measured(SessionId, RowKey, f32),
    /// The user came to select text in the transcript, or nothing is selected any more.
    Selecting(bool),
    /// The time, every [`DRAFT_TICK`] while a draft is unsaved.
    DraftTick(Instant),
    /// A file was dropped on the window.
    Dropped(PathBuf),
    /// The user asked to scroll the transcript to its latest entry.
    ToLatest,
    /// The user clicked a copy button in the transcript, which copies this text.
    Copy(String),
    /// A tick while something is copied: the copy button's confirmation ends once
    /// [`COPIED_FOR`] has passed.
    CopyFade,
}

/// The Session tab for the selected session `model`, its answers drawn in the colours of
/// `tokens`, the token set of the active theme, and its tool calls' widgets as `widgets`
/// holds them. The flow rail's approve button is enabled when the gate is `approvable`, as
/// the core tells it.
pub fn view<'a>(
    model: &SessionViewModel<'a>,
    state: &'a SessionState,
    widgets: &'a Widgets,
    approvable: bool,
    tokens: &Tokens,
) -> Element<'a, Message> {
    let mut page = column![breadcrumb::breadcrumb(&model.breadcrumb, trailing(model))];
    if let Some(workflow) = &model.workflow {
        page = page.push(flow_rail::rail(workflow, None, approvable, tokens));
    }
    if let Some(archived) = model.archived {
        page = page.push(layout::archived_banner(&model.id, archived));
    }
    let (alone, under_strip) = TRANSCRIPT_TOP;
    let top = if model.children.is_empty() {
        alone
    } else {
        page = page.push(centered(
            children_strip(model),
            Padding::ZERO.top(under_strip),
        ));
        under_strip
    };
    if model.loading {
        // Styled as every tab that has nothing to show yet.
        page = page.push(layout::empty(LOADING));
    } else if model.load_failed {
        page = page.push(layout::empty_failed(LOAD_FAILED));
    } else {
        // The scrollable spans the window, so its scrollbar sits at the window's edge, clear
        // of the column.
        let transcript = scrollable(centered(
            entries::transcript(model, state, widgets, tokens),
            Padding::ZERO.top(top),
        ))
        .anchor_bottom()
        .on_scroll(|viewport| Message::Session(SessionMessage::Scrolled(Visible::of(viewport))))
        .id(state.scroll.clone())
        .width(Length::Fill)
        .height(Length::Fill);
        // The transcript stays the first layer whether the button shows or not, so showing
        // it keeps the transcript's scroll position.
        let latest: Element<'a, Message> = if away_from_the_end(state.visible) {
            latest_button()
        } else {
            Space::new().into()
        };
        page = page.push(stack![widget::wheel_to_widgets(transcript.into()), latest]);
    }
    // An archived session is read-only: it takes no prompt until it is restored.
    if model.archived.is_none() {
        page = page.push(centered(
            composer(model, state),
            Padding::ZERO.top(12).bottom(16),
        ));
    }
    // No other tab's page is a container, so iced builds the tab's widgets anew whenever
    // it is shown again instead of handing them another tab's state: the transcript then
    // always stands at its end.
    container(page).into()
}

/// Whether the transcript's viewport `visible` stands further than [`LATEST_SLACK`] from its
/// end, so the button that scrolls there shows.
fn away_from_the_end(visible: Option<Visible>) -> bool {
    visible.is_some_and(|visible| visible.bottom > LATEST_SLACK)
}

/// The button at the transcript's bottom right that scrolls it to its latest entry. Only the
/// button takes the pointer: the wheel and clicks beside it reach the transcript.
fn latest_button<'a>() -> Element<'a, Message> {
    let label = row![
        text(LATEST).size(theme::SMALL),
        icon(Icon::ChevronDown, |tokens| tokens.text_soft)
    ]
    .spacing(4)
    .align_y(Alignment::Center);
    container(
        container(
            button(label)
                .padding([3, 10])
                .style(style::floating_button)
                .on_press(Message::Session(SessionMessage::ToLatest)),
        )
        .id(LATEST_ID),
    )
    .padding(LATEST_INSET)
    .width(Length::Fill)
    .height(Length::Fill)
    .align_right(Length::Fill)
    .align_bottom(Length::Fill)
    .into()
}

/// How wide the transcript's rows are in the viewport `visible`: the frame's width, or less
/// when the window's margins leave less. Without a viewport the frame is assumed to have
/// room to grow to its widest.
fn text_width(visible: Option<Visible>) -> f32 {
    visible.map_or(FRAME_WIDTH, |visible| {
        (visible.width - 2.0 * MARGIN_X).clamp(0.0, FRAME_WIDTH)
    })
}

/// `content` in the frame every tab shares, with `padding` above and below.
fn centered(content: Element<'_, Message>, padding: Padding) -> Element<'_, Message> {
    layout::framed(content, padding).into()
}

/// The strip of the session's children: one card each, in the order they were started, at
/// most [`CARDS_PER_LINE`] on a line and all of the same width.
fn children_strip<'a>(model: &SessionViewModel<'_>) -> Element<'a, Message> {
    // The view model lists the newest child first.
    let children: Vec<&SessionNode> = model.children.iter().rev().collect();
    let per_line = children.len().min(CARDS_PER_LINE);
    let lines = children.chunks(CARDS_PER_LINE).map(|line| {
        let cards = line.iter().map(|child| child_card(child, per_line));
        // A line that is not full keeps the width of its cards: empty room stands in for
        // the missing ones.
        let missing = per_line.saturating_sub(line.len());
        let room = (0..missing).map(|_| Space::new().width(Length::Fill).into());
        Row::with_children(cards.chain(room))
            .spacing(CARD_GAP)
            .into()
    });
    Column::with_children(lines).spacing(CARD_GAP).into()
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
                .style(style::muted),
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
        .into()
}

/// The most characters of a child's title its card shows when `per_line` cards share a
/// line: the narrower the card, the less of the title fits beside the rest.
fn card_title_budget(per_line: usize) -> usize {
    match per_line {
        0 | 1 => 60,
        2 => 28,
        _ => 10,
    }
}

/// What a child is called beside its siblings: the repository it works in, which tells
/// them apart, or its title when it works in none.
fn child_name(child: &SessionNode) -> &str {
    if child.scope_label.is_empty() {
        &child.title
    } else {
        &child.scope_label
    }
}

/// The display name of `repository` in the session's project, or its id when the project
/// does not list it.
fn repository_name(model: &SessionViewModel<'_>, repository: &RepositoryId) -> String {
    model
        .repositories
        .iter()
        .find(|node| &node.id == repository)
        .map_or_else(|| repository.to_string(), |node| node.name.clone())
}

/// Applies `message` to the Session tab and returns the follow-up work.
///
/// Prompts, permission answers and settings go to the current session through the core
/// [`App`], an answer to a child's permission request to that child; when it refuses, the
/// error bar shows why. A clicked link is opened in the background, in the application's
/// process environment (see [`link`]): a web link with the session's `link_opener`, a file or
/// folder with its `file_opener`.
pub fn update(state: &mut State, message: SessionMessage) -> Task<Message> {
    let current = state.app.current_session();
    let target = match &message {
        SessionMessage::Attached(id, _)
        | SessionMessage::Pasted(id, _)
        | SessionMessage::PasteSaved(id, _)
        | SessionMessage::PastedText(id, _)
        | SessionMessage::Prepared { session: id, .. } => Some(id.clone()),
        _ => current.clone(),
    };
    let task = apply(state, current, message);
    if let Some(target) = target {
        sync_draft(state, &target);
    }
    task
}

/// Applies `message` as [`update`] describes, the current session being `current`.
fn apply(state: &mut State, current: Option<SessionId>, message: SessionMessage) -> Task<Message> {
    if starts_input(&message) {
        let Some(id) = current else {
            return Task::none();
        };
        let sending = state
            .session
            .composer(&id)
            .is_some_and(|composer| composer.sending);
        if sending {
            return Task::none();
        }
        return input(state, &id, message);
    }
    let session = &mut state.session;
    match message {
        SessionMessage::Prompt(_)
        | SessionMessage::Recall(_)
        | SessionMessage::Submit
        | SessionMessage::Attach
        | SessionMessage::RemoveAttachment(_)
        | SessionMessage::Paste => {}
        SessionMessage::Prepared {
            session: id,
            text,
            files,
            dir,
            result,
        } => {
            return prepared(state, &id, &text, &files, dir, result);
        }
        SessionMessage::Stop => return stop(state),
        SessionMessage::Attached(id, files) => attached(session, &id, files),
        SessionMessage::Pasted(id, pasted) => return pasted_into(state, &id, pasted),
        SessionMessage::PastedText(id, text) => window_text(session, &id, text),
        SessionMessage::PasteSaved(id, saved) => return image_saved(session, &id, saved),
        SessionMessage::ToggleEntry(index) => {
            if let Some(current) = state.app.current_session() {
                toggle(&mut session.expanded, (current, index));
            }
        }
        SessionMessage::ToggleTools(first) => {
            if let Some(current) = state.app.current_session() {
                toggle(&mut session.expanded_tools, (current, first));
            }
        }
        SessionMessage::AnswerPermission(permission, option) => {
            on_current_session(state, |app, session| {
                app.answer_permission(session, permission, option)
            });
        }
        SessionMessage::AnswerChildPermission(child, permission, option) => {
            app::report(
                &mut state.error,
                state.app.answer_permission(child, permission, option),
            );
        }
        SessionMessage::SetAutoAllow(enabled) => {
            on_current_session(state, |app, session| app.set_auto_allow(session, enabled));
        }
        SessionMessage::SetBackend(backend) => {
            on_current_session(state, |app, session| app.switch_backend(session, backend));
            // The switch can append a notice to the transcript.
            sync_markdown(state);
        }
        SessionMessage::SetModel(value) => {
            on_current_session(state, |app, session| app.set_model(session, value));
        }
        SessionMessage::SetEffort(value) => {
            on_current_session(state, |app, session| app.set_effort(session, value));
        }
        SessionMessage::LinkClicked(uri) => return open_link(state, &uri),
        SessionMessage::PathsChecked(id, answers) => {
            for (path, exists) in answers {
                session.markdown.record(&id, path, exists);
            }
            sync_markdown(state);
        }
        SessionMessage::Proposal(id, message) => return proposal::update(state, id, message),
        SessionMessage::Settings(id, message) => {
            return settings_proposal::update(state, id, message);
        }
        SessionMessage::Question(id, message) => return question::update(state, id, message),
        SessionMessage::StopChildren => {
            on_current_session(state, |app, session| app.stop_children(&session));
        }
        SessionMessage::ToLatest => return to_the_end(session),
        SessionMessage::Copy(text) => return copy(session, text),
        SessionMessage::CopyFade => fade_copied(session),
        SessionMessage::Scrolled(visible) => {
            session.heights.set_width(visible.width);
            session.visible = Some(visible);
        }
        SessionMessage::Measured(owner, key, extent) => {
            return measured(state, &owner, key, extent);
        }
        SessionMessage::Selecting(selecting) => session.selecting = selecting,
        SessionMessage::DraftTick(now) => draft_tick(state, now),
        SessionMessage::Dropped(path) => dropped(state, current, path),
    }
    Task::none()
}

/// Remembers that the row `key` of the session `owner` was laid out at `extent`.
///
/// The transcript is pinned to its end, which keeps the view still when a row above the
/// viewport turns out taller or shorter than assumed, but moves it when a row below does.
/// So for a row of the current session below the viewport the transcript is scrolled by the
/// difference, and the content in view stays where it is.
fn measured(state: &mut State, owner: &SessionId, key: RowKey, extent: f32) -> Task<Message> {
    let session = &mut state.session;
    let shift = state
        .app
        .session_view()
        .filter(|model| &model.id == owner)
        .zip(session.visible)
        .and_then(|(model, visible)| {
            let all = session.rows.rows(&model);
            let width = text_width(Some(visible));
            let extents = entries::extents(&model, &session.heights, &all, width);
            let index = all.iter().position(|row| row.key == key)?;
            let assumed = *extents.get(index)?;
            let after: f32 = extents.iter().skip(index.saturating_add(1)).sum();
            (after + assumed <= visible.bottom).then_some(extent - assumed)
        })
        .filter(|shift| shift.abs() > f32::EPSILON);
    session.heights.record(owner, key, extent);
    let (Some(shift), Some(visible)) = (shift, session.visible.as_mut()) else {
        return Task::none();
    };
    visible.bottom += shift;
    operation::scroll_by(
        session.scroll.clone(),
        operation::AbsoluteOffset { x: 0.0, y: shift },
    )
}

/// Brings the window of the current session's transcript up to date with its rows, their
/// heights, the viewport and whether the user selects: the window kept so far stays while
/// it serves, see [`window::keep`].
///
/// Runs after every message, since nearly any of them can change one of those, so the view
/// only reads the window. `model` is the current session as `tab` shows it, `None` while no
/// session is selected; the rows of its transcript are built again only when they changed.
pub(crate) fn keep_window(
    session: &mut SessionState,
    tab: app::Tab,
    model: Option<&SessionViewModel<'_>>,
) {
    let Some(model) = model else {
        session.shown = None;
        return;
    };
    // A selection belongs to the transcript it was made in: it is gone once another
    // session's transcript or another tab is shown.
    let elsewhere = tab != app::Tab::Session;
    if elsewhere
        || session
            .shown
            .as_ref()
            .is_some_and(|kept| kept.session != model.id)
    {
        session.selecting = false;
    }
    let all = session.rows.refresh(model);
    let width = text_width(session.visible);
    entries::keep_estimates(model, &mut session.heights, all, width);
    let extents = entries::extents(model, &session.heights, all, width);
    let kept = session
        .shown
        .as_ref()
        .filter(|kept| kept.session == model.id && kept.width.to_bits() == width.to_bits())
        .map(|kept| (kept.window.rows.clone(), kept.count));
    let window = window::keep(&extents, session.visible, kept, session.selecting);
    session.shown = Some(Kept {
        session: model.id.clone(),
        width,
        count: all.len(),
        window,
    });
}

/// What Enter does on the Session tab when no widget took the key: it approves the newest
/// undecided proposal of the current session, as its `Approve split` button does, unless
/// the session is archived, which keeps it read-only.
pub(crate) fn press_enter(state: &mut State) -> Task<Message> {
    let archived = state
        .app
        .session_view()
        .is_some_and(|model| model.archived.is_some());
    if archived {
        return Task::none();
    }
    // The newest undecided card of either kind is the one Enter approves.
    let settings = state.app.session_view().is_some_and(|model| {
        model.entries.iter().rev().find_map(|entry| match entry {
            Entry::Proposal { decision: None, .. } => Some(false),
            Entry::Settings { decision: None, .. } => Some(true),
            _ => None,
        }) == Some(true)
    });
    if settings {
        settings_proposal::approve_newest(state)
    } else {
        proposal::approve_newest(state)
    }
}

/// Takes `entry` out of `expanded` when it is in it, and puts it in when it is not.
fn toggle(expanded: &mut HashSet<(SessionId, usize)>, entry: (SessionId, usize)) {
    if !expanded.remove(&entry) {
        expanded.insert(entry);
    }
}

/// Parses what the current session's answers gained since the last call, and gives every
/// undecided proposal of the session a draft for its approval card.
///
/// Runs after every change that can add answer text or proposals or switch the session, so
/// the view only reads parsed Markdown and existing drafts.
pub(crate) fn sync_markdown(state: &mut State) {
    if let Some(model) = state.app.session_view() {
        state.session.markdown.sync(&model, state.home.as_deref());
    }
    proposal::sync_drafts(state);
}

/// A path as an answer wrote it, with the places to look for it.
type PathCheck = (PathBuf, Vec<PathBuf>);

/// Asks, on a thread of its own per session, whether the paths the answers named since the
/// last call exist; the answers come back as [`SessionMessage::PathsChecked`].
///
/// A path exists when one of the places to look for it does. Runs after every update that
/// is not part of a stream of frames, so the update loop never touches the filesystem.
pub(crate) fn check_paths(state: &mut State) -> Task<Message> {
    let mut batches: Vec<(SessionId, Vec<PathCheck>)> = Vec::new();
    for (session, path, candidates) in state.session.markdown.take_checks() {
        match batches.iter_mut().find(|(id, _)| *id == session) {
            Some((_, paths)) => paths.push((path, candidates)),
            None => batches.push((session, vec![(path, candidates)])),
        }
    }
    Task::batch(batches.into_iter().map(|(session, paths)| {
        Task::future(off_loop("path-checker", move || {
            paths
                .into_iter()
                .map(|(path, candidates)| {
                    let exists = candidates.iter().any(|candidate| candidate.exists());
                    (path, exists)
                })
                .collect::<Vec<_>>()
        }))
        // When the thread could not start or broke down, the paths stay text.
        .and_then(move |answers| {
            Task::done(Message::Session(SessionMessage::PathsChecked(
                session.clone(),
                answers,
            )))
        })
    }))
}

/// Applies `message`, which starts new input, to the composer of the current session `id`;
/// a paste and the file dialog tag what they bring back with `id`, so it lands there even
/// when another session is shown by then.
fn input(state: &mut State, id: &SessionId, message: SessionMessage) -> Task<Message> {
    let composer = composer_mut(&mut state.session, &state.app, id);
    match message {
        SessionMessage::Prompt(action) => {
            let edit = action.is_edit();
            composer.prompt.perform(action);
            // An edit makes a recalled prompt the user's own draft; a recall in another
            // session's composer stays.
            if edit
                && state
                    .session
                    .recall
                    .as_ref()
                    .is_some_and(|recall| &recall.session == id)
            {
                state.session.recall = None;
            }
        }
        SessionMessage::Recall(step) => recall_prompt(state, id, step),
        SessionMessage::Submit => return submit(state),
        SessionMessage::Attach => {
            let id = id.clone();
            return Task::perform(pick_files(), move |files| {
                Message::Session(SessionMessage::Attached(id.clone(), files))
            });
        }
        SessionMessage::RemoveAttachment(index) => {
            if index < composer.attachments.len() {
                composer.attachments.remove(index);
            }
        }
        SessionMessage::Paste => {
            composer.reading += 1;
            let id = id.clone();
            return paste::read(state.session.clipboard)
                .map(move |pasted| Message::Session(SessionMessage::Pasted(id.clone(), pasted)));
        }
        _ => {}
    }
    Task::none()
}

/// Attaches the image pasted into `id` that was saved, or reports why it could not be. An
/// image saved for a session deleted meanwhile is removed again, so it brings no folder of
/// the session back.
fn image_saved(
    session: &mut SessionState,
    id: &SessionId,
    saved: Result<PathBuf, String>,
) -> Task<Message> {
    let Some(composer) = session.composers.get_mut(id) else {
        // The session was deleted while the image was saved: nothing will ever send it.
        return saved.map_or_else(|_| Task::none(), |path| paste::discard(path).discard());
    };
    composer.pasting = composer.pasting.saturating_sub(1);
    match saved {
        Ok(path) => {
            composer.attachments.push(path);
            Task::none()
        }
        Err(error) => Task::done(Message::Error(error)),
    }
}

/// Whether `message` starts new input, which a composer ignores while it prepares a prompt.
/// What is in flight (`Attached`, `Pasted`, `PastedText`, `PasteSaved`) still lands.
fn starts_input(message: &SessionMessage) -> bool {
    matches!(
        message,
        SessionMessage::Prompt(_)
            | SessionMessage::Recall(_)
            | SessionMessage::Submit
            | SessionMessage::Attach
            | SessionMessage::RemoveAttachment(_)
            | SessionMessage::Paste
    )
}

/// Resumes the current session when it can be resumed (Partitur's close interrupted it and
/// nothing of it waits for the user's answer), then empties the prompt box, which may hold
/// blanks, and scrolls to the end; any other session is left alone.
fn resume(state: &mut State) -> Task<Message> {
    let Some(id) = state.app.current_session() else {
        return Task::none();
    };
    if !state.app.resumable(&id) || app::report(&mut state.error, state.app.resume(&id)).is_none() {
        return Task::none();
    }
    composer_mut(&mut state.session, &state.app, &id).prompt = text_editor::Content::new();
    state.session.recall = None;
    to_the_end(&mut state.session)
}

/// Whether the composer offers to resume the session: it can be resumed and neither a
/// prompt nor an attachment waits to be sent.
fn resumable(model: &SessionViewModel<'_>, composer: &Composer) -> bool {
    model.resumable && composer.prompt.text().trim().is_empty() && composer.attachments.is_empty()
}

/// Sends the prompt and the attachments, then empties the prompt box, scrolls to the end and
/// puts the cursor back into the box.
///
/// The prompt goes out trimmed. A blank prompt without attachments resumes an interrupted
/// session and is not sent otherwise.
fn submit(state: &mut State) -> Task<Message> {
    let Some(id) = state.app.current_session() else {
        return Task::none();
    };
    let composer = composer_mut(&mut state.session, &state.app, &id);
    let text = composer.prompt.text();
    let prompt = text.trim();
    if prompt.is_empty() && composer.attachments.is_empty() && !composer.pasting() {
        return resume(state);
    }
    if !sendable(prompt, &composer.attachments) || composer.pasting() {
        return Task::none();
    }
    if composer.attachments.is_empty() {
        if app::report(&mut state.error, state.app.submit_prompt(prompt)).is_none() {
            return Task::none();
        }
        composer_mut(&mut state.session, &state.app, &id).prompt = text_editor::Content::new();
        return after_sending(&mut state.session);
    }
    let prompt = prompt.to_owned();
    let files = composer.attachments.clone();
    let Some(dir) = app::report(&mut state.error, state.app.attachment_dir(&id)) else {
        return Task::none();
    };
    composer_mut(&mut state.session, &state.app, &id).sending = true;
    prepare::prepare(dir.clone(), files.clone()).map(move |result| {
        Message::Session(SessionMessage::Prepared {
            session: id.clone(),
            text: prompt.clone(),
            files: files.clone(),
            dir: dir.clone(),
            result,
        })
    })
}

/// Sends the prompt whose files were prepared, then empties the prompt box of `session`,
/// drops the attachments the preparation took (a chip that landed meanwhile stays) and
/// scrolls to the end while `session` is still the one shown. A failed preparation, or a session that takes no prompt now, keeps the composer
/// and shows why; the copies already written in `dir` are removed then, even when the
/// session is gone.
fn prepared(
    state: &mut State,
    session: &SessionId,
    text: &str,
    files: &[PathBuf],
    dir: PathBuf,
    result: Result<Vec<Prepared>, String>,
) -> Task<Message> {
    if let Some(composer) = state.session.composers.get_mut(session) {
        composer.sending = false;
    }
    let list = match result {
        Ok(list) => list,
        Err(error) => {
            state.error = Some(error);
            return Task::none();
        }
    };
    // Only the records are kept for a refusal; the encoded contents move into the prompt.
    let records = list.iter().map(|prepared| prepared.sent.clone()).collect();
    let sent = app::report(
        &mut state.error,
        state.app.submit_prepared(session, text, list),
    );
    if sent.is_none() {
        return prepare::discard(dir, records).discard();
    }
    if let Some(composer) = state.session.composers.get_mut(session) {
        composer.prompt = text_editor::Content::new();
        for file in files {
            if let Some(index) = composer.attachments.iter().position(|a| a == file) {
                composer.attachments.remove(index);
            }
        }
    }
    // Another session's transcript and composer may be shown by now; they stay as they are,
    // and only a recall in the session that sent ends.
    if state.app.current_session().as_ref() != Some(session) {
        if state
            .session
            .recall
            .as_ref()
            .is_some_and(|recall| &recall.session == session)
        {
            state.session.recall = None;
        }
        return Task::none();
    }
    after_sending(&mut state.session)
}

/// What follows a sent prompt: a recall ends, since the history it counted back in grew, the
/// transcript scrolls to its end and the prompt box takes the focus again, also after a click
/// on `Send`.
fn after_sending(session: &mut SessionState) -> Task<Message> {
    session.recall = None;
    Task::batch([to_the_end(session), operation::focus(PROMPT)])
}

/// Shows the Session tab with `prefix` before the current session's draft in the prompt box,
/// its cursor at the end and the focus in the box: how a request for changes starts, to a
/// gate or to a review. A draft that begins with `prefix` already is kept as it is.
pub(crate) fn prefill_prompt(state: &mut State, prefix: &str) -> Task<Message> {
    state.tab = app::Tab::Session;
    let Some(id) = state.app.current_session() else {
        return Task::none();
    };
    let composer = composer_mut(&mut state.session, &state.app, &id);
    let draft = composer.prompt.text();
    let text = if draft.starts_with(prefix) {
        draft
    } else {
        format!("{prefix}{draft}")
    };
    let mut prompt = text_editor::Content::with_text(&text);
    prompt.perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
    composer.prompt = prompt;
    sync_draft(state, &id);
    operation::focus(PROMPT)
}

/// Scrolls the transcript to its end, where the prompt just sent stands.
pub(crate) fn to_the_end(session: &mut SessionState) -> Task<Message> {
    // The rows at the end are laid out in the frame the transcript scrolls there.
    shows_the_end(session);
    // The transcript is anchored at the bottom, so its offsets count from its end: the
    // start offset is the newest entry, and `snap_to_end` would jump to the oldest.
    operation::snap_to(session.scroll.clone(), operation::RelativeOffset::START)
}

/// The transcript entries of the session `model` whose rows the Session tab lays out, as
/// the window it keeps says; none while it keeps no window for that session.
pub(crate) fn laid_out_entries(
    model: &SessionViewModel<'_>,
    session: &SessionState,
) -> Range<usize> {
    let Some(kept) = session
        .shown
        .as_ref()
        .filter(|kept| kept.session == model.id)
    else {
        return 0..0;
    };
    let all = session.rows.rows(model);
    let laid_out = all.get(kept.window.rows.clone()).unwrap_or_default();
    let mut entries = laid_out.iter().filter_map(|row| match row.key {
        RowKey::Conversation(_) | RowKey::Timeline(_) => Some(row.entries.clone()),
        RowKey::Pending | RowKey::ChildPermission(_) => None,
    });
    let Some(first) = entries.next() else {
        return 0..0;
    };
    // The rows of the window follow each other, so their entries do as well.
    entries.fold(first, |all, row| {
        all.start.min(row.start)..all.end.max(row.end)
    })
}

/// Opens `uri`, clicked in an answer, in the background: a web link with the current
/// session's `link_opener`, a file or folder, a relative one taken from the session's working
/// folder, with its `file_opener`; without a current session or opener the error bar says why.
fn open_link(state: &mut State, uri: &str) -> Task<Message> {
    let bases: Vec<PathBuf> = state
        .app
        .session_view()
        .map(|model| model.cwd.clone())
        .into_iter()
        .collect();
    link::open_clicked(state, uri, &bases)
}

/// Writes `text` to the clipboard and notes it as copied now, so its button reads `Copied`.
fn copy(session: &mut SessionState, text: String) -> Task<Message> {
    session.copied = Some((text.clone(), Instant::now()));
    iced::clipboard::write(text)
}

/// Forgets what was copied once [`COPIED_FOR`] has passed since.
fn fade_copied(session: &mut SessionState) {
    if session
        .copied
        .as_ref()
        .is_some_and(|(_, at)| at.elapsed() >= COPIED_FOR)
    {
        session.copied = None;
    }
}

/// Notes that the transcript's viewport stands at its end, before its scrollable reports it.
pub(crate) fn shows_the_end(session: &mut SessionState) {
    if let Some(visible) = session.visible.as_mut() {
        visible.bottom = 0.0;
    }
}

/// Whether there is something to send: trimmed prompt text or an attachment.
fn sendable(trimmed_prompt: &str, attachments: &[PathBuf]) -> bool {
    !trimmed_prompt.is_empty() || !attachments.is_empty()
}

/// Runs `command` on the current session, showing its error in the error bar.
fn on_current_session(
    state: &mut State,
    command: impl FnOnce(&mut App, SessionId) -> Result<(), AppError>,
) {
    let result = state
        .app
        .current_session()
        .ok_or(AppError::NoCurrentSession)
        .and_then(|session| command(&mut state.app, session));
    app::report(&mut state.error, result);
}

/// Puts what the clipboard held when the user pasted into `id` into that session's composer:
/// files as attachments, text into the prompt, and an image, once it is saved in the
/// background, as an attachment. A session deleted meanwhile has no composer, and the paste is
/// dropped.
fn pasted_into(state: &mut State, id: &SessionId, pasted: paste::Pasted) -> Task<Message> {
    let dir = match (&state.session.paste_dir, &pasted) {
        (Some(dir), _) => Ok(dir.clone()),
        (None, paste::Pasted::Image(_)) => {
            state.app.attachment_dir(id).map(|dir| dir.join(PASTED_DIR))
        }
        (None, _) => Ok(PathBuf::new()),
    };
    let session = &mut state.session;
    let Some(composer) = session.composers.get_mut(id) else {
        return Task::none();
    };
    composer.reading = composer.reading.saturating_sub(1);
    match pasted {
        paste::Pasted::Files(files) => composer.attachments.extend(files),
        paste::Pasted::Text(text) => paste_text(composer, text),
        paste::Pasted::Image(image) => {
            let dir = match dir {
                Ok(dir) => dir,
                Err(error) => return Task::done(Message::Error(error.to_string())),
            };
            composer.pasting += 1;
            let id = id.clone();
            return paste::save(dir, image)
                .map(move |saved| Message::Session(SessionMessage::PasteSaved(id.clone(), saved)));
        }
        // The system clipboard could not be read: the window's own clipboard may still
        // hold text, as before pasting files was possible.
        paste::Pasted::Nothing => {
            let id = id.clone();
            return iced::clipboard::read()
                .map(move |text| Message::Session(SessionMessage::PastedText(id.clone(), text)));
        }
    }
    Task::none()
}

/// Attaches `files`, picked in the file dialog opened in `id`, to that session's composer,
/// unless the session is gone.
fn attached(session: &mut SessionState, id: &SessionId, files: Vec<PathBuf>) {
    if let Some(composer) = session.composers.get_mut(id) {
        composer.attachments.extend(files);
    }
}

/// Pastes `text`, read from the window's own clipboard for a paste into `id`, into that
/// session's composer, unless it is empty or the session is gone.
fn window_text(session: &mut SessionState, id: &SessionId, text: Option<String>) {
    let composer = session.composers.get_mut(id);
    if let (Some(composer), Some(text)) = (composer, text.filter(|text| !text.is_empty())) {
        paste_text(composer, text);
    }
}

/// Pastes `text` into the composer's prompt at the cursor, over the selection.
fn paste_text(composer: &mut Composer, text: String) {
    composer
        .prompt
        .perform(text_editor::Action::Edit(text_editor::Edit::Paste(
            Arc::new(text),
        )));
}

/// Lets the user pick files in the desktop's file dialog; none when it is cancelled.
async fn pick_files() -> Vec<PathBuf> {
    let files = rfd::AsyncFileDialog::new().pick_files().await;
    files
        .unwrap_or_default()
        .iter()
        .map(|file| file.path().to_path_buf())
        .collect()
}

/// Everything under the transcript: the attachments, the framed prompt and the options row.
///
/// The parts are keyed, so the chips coming and going above the prompt box do not move the
/// box to another place in the widget tree, where it would lose its state and the focus.
fn composer<'a>(model: &SessionViewModel<'_>, state: &'a SessionState) -> Element<'a, Message> {
    let shown = state.composer(&model.id).unwrap_or(&state.blank);
    let mut composer = keyed_column([]).spacing(8);
    if !shown.attachments.is_empty() || shown.pasting > 0 {
        composer = composer.push(
            "chips",
            attachment_chips(&shown.attachments, shown.pasting, &state.thumbnails),
        );
    }
    composer
        .push("prompt", prompt_frame(model, shown, state.recall.as_ref()))
        .push("options", options(model))
        .into()
}

/// Steps the recall of the sent prompts of `id`, the current session, as `step` asks, filling
/// the recalled prompt into its composer with the cursor at its end, or emptying the box past
/// the newest. Without a sent prompt nothing changes.
fn recall_prompt(state: &mut State, id: &SessionId, step: RecallStep) {
    let Some(model) = state.app.session_view() else {
        return;
    };
    let prompts = recall::sent_prompts(model.entries);
    if prompts.is_empty() {
        return;
    }
    let session = &mut state.session;
    session.recall = recall::step(session.recall.as_ref(), &model.id, &prompts, step);
    let prompt = match &session.recall {
        Some(recall) => {
            let mut prompt = text_editor::Content::with_text(&recall.filled);
            prompt.perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
            prompt
        }
        None => text_editor::Content::new(),
    };
    if let Some(composer) = session.composers.get_mut(id) {
        composer.prompt = prompt;
    }
}

/// Whether the shown session waits for a decision a bare key makes on the Session tab: an
/// open question (the digits), an open gate or an undecided proposed split (Enter). The
/// prompt box then does not take the focus by itself, so those keys reach the window.
pub(crate) fn takes_bare_keys(state: &State) -> bool {
    let current = state.app.current_session();
    state.app.current_question().is_some()
        || state
            .app
            .current_workflow()
            .is_some_and(|workflow| workflow.gate.is_some())
        || state
            .session
            .proposals
            .keys()
            .chain(state.session.settings.keys())
            .any(|(session, _)| Some(session) == current.as_ref())
}

/// Stops the current session's running turn, as the `Stop` button and Escape do; nothing
/// while no turn runs. In an orchestrator only its own turn stops, not its children's.
pub(crate) fn stop(state: &mut State) -> Task<Message> {
    if state
        .app
        .session_view()
        .is_some_and(|model| model.running())
    {
        app::report(&mut state.error, state.app.cancel());
    }
    Task::none()
}

/// The frame around the attach button, the prompt box, the keys that send the prompt and
/// break its line, and the send button. While a turn runs the stop button stands for the
/// send button and the keys are not named, since Enter then sends nothing.
fn prompt_frame<'a>(
    model: &SessionViewModel<'_>,
    state: &'a Composer,
    recall: Option<&Recall>,
) -> Element<'a, Message> {
    let running = model.running();
    let attach = button(container(icon(Icon::Plus, |tokens| tokens.muted)).center(Length::Fill))
        .padding(0)
        .width(ATTACH_SIZE)
        .height(ATTACH_SIZE)
        .style(style::row_button)
        .on_press(Message::Session(SessionMessage::Attach));
    // The frame is the prompt's only border, so the box itself has none and no padding.
    // The box keeps its action handler while the prompt is being prepared, so it still takes
    // its keys (Enter and digits would reach the window's shortcuts otherwise); `update`
    // ignores the edits and the sending then.
    let keys = prompt_keys::PromptKeys::of(
        &state.prompt,
        running,
        prompt_keys::recall_ready(&state.prompt, recall, &model.id),
    );
    let editor = text_editor(&state.prompt)
        .id(PROMPT)
        .placeholder(placeholder(model))
        .on_action(|action| Message::Session(SessionMessage::Prompt(action)))
        .key_binding(move |press| prompt_keys::binding(press, keys))
        .padding(0)
        .line_height(Pixels(theme::LINE_HEIGHT))
        .max_height(PROMPT_MAX_HEIGHT)
        .style(|theme: &Theme, _status| {
            let tokens = theme::tokens(theme);
            text_editor::Style {
                background: tokens.panel.into(),
                border: Border::default(),
                placeholder: tokens.muted,
                value: tokens.text,
                selection: tokens.selection,
            }
        });
    let mut line = row![attach, editor].spacing(10).align_y(Alignment::Center);
    let label = |word| text(word).size(theme::SMALL);
    line = if running {
        line.push(
            button(label("Stop"))
                .padding([3, 10])
                .style(style::danger_button)
                .on_press(Message::Session(SessionMessage::Stop)),
        )
    } else if state.sending {
        line.push(text("sending…").size(theme::SMALL).style(style::muted))
    } else {
        let resume = resumable(model, state) && !state.pasting();
        let can_send =
            resume || sendable(state.prompt.text().trim(), &state.attachments) && !state.pasting();
        line.push(key_hints(resume)).push(
            button(label(if resume { "Resume" } else { "Send" }))
                .padding([3, 10])
                .style(style::primary_button)
                .on_press_maybe(can_send.then_some(Message::Session(SessionMessage::Submit))),
        )
    };
    container(line)
        .padding([10, 14])
        .style(|theme: &Theme| {
            let tokens = theme::tokens(theme);
            container::Style {
                background: Some(tokens.panel.into()),
                border: Border::default()
                    .rounded(style::CARD_RADIUS)
                    .width(1)
                    .color(tokens.border_input),
                ..container::Style::default()
            }
        })
        .into()
}

/// What the empty prompt box says: whom the prompt goes to. An orchestrator's says what a
/// prompt is good for now: changing the split while a proposal is undecided, steering
/// while its children work.
fn placeholder(model: &SessionViewModel<'_>) -> String {
    if model.orchestrator {
        let undecided = |entry: &Entry| matches!(entry, Entry::Proposal { decision: None, .. });
        if model.entries.iter().any(undecided) {
            return CHANGE_THE_SPLIT.to_owned();
        }
        if model.children.iter().any(in_turn) {
            return STEER.to_owned();
        }
    }
    if model.resumable {
        return RESUMES.to_owned();
    }
    let scope = model.breadcrumb.last().map_or("", String::as_str);
    format!("Ask {scope}…")
}

/// The keys the prompt box answers to, each with what it does: `Enter` resumes the session
/// when `resume` is set and sends the prompt otherwise.
fn key_hints<'a>(resume: bool) -> Element<'a, Message> {
    let enter = if resume { "resume" } else { "send" };
    let hints = [("Enter", enter), ("Shift Enter", "newline")]
        .into_iter()
        .map(|(keys, action)| {
            row![
                badge::key_cap(keys),
                text(action).size(theme::TINY).style(style::muted)
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into()
        });
    Row::with_children(hints).spacing(10).into()
}

/// One chip per attached file: an image's thumbnail once `thumbnails` has it (found by
/// `thumbnail-<index>`), its name and a button that removes it. While pasted images are being
/// saved, one more chip says so.
fn attachment_chips<'a>(
    attachments: &'a [PathBuf],
    pasting: usize,
    thumbnails: &'a Thumbnails,
) -> Element<'a, Message> {
    let chips = attachments.iter().enumerate().map(|(index, path)| {
        let remove = button(icon(Icon::Close, |tokens| tokens.muted))
            .padding(2)
            .style(style::row_button)
            .on_press(Message::Session(SessionMessage::RemoveAttachment(index)));
        let remove = container(remove).id(format!("remove-attachment-{index}"));
        let mut line = row![].spacing(4).align_y(Alignment::Center);
        if let Some(picture) = thumbnails.get(path) {
            let picture = iced::widget::image(picture.clone()).height(f32::from(THUMB_SIDE));
            line = line.push(container(picture).id(format!("thumbnail-{index}")));
        }
        attachment_chip(
            line.push(text(file_name(path)).size(theme::SMALL))
                .push(remove),
            Padding::from([1, 4]).left(8),
        )
    });
    let pending = (pasting > 0).then(|| {
        container(text("pasting…").size(theme::SMALL).style(style::muted))
            .padding(Padding::from([1, 8]))
            .style(badge::surface)
            .into()
    });
    Row::with_children(chips.chain(pending))
        .spacing(6)
        .wrap()
        .into()
}

/// `content` in the small surface chip an attachment is shown in, padded by `padding`.
fn attachment_chip<'a>(
    content: impl Into<Element<'a, Message>>,
    padding: Padding,
) -> Element<'a, Message> {
    container(content)
        .padding(padding)
        .style(badge::surface)
        .into()
}

/// The file's name, or the whole path when it has none.
fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// The row under the prompt: the model and effort pickers (when the backend offers them),
/// the backend picker, the auto-allow switch, the button that stops an orchestrator's
/// children (while one of them is in a turn) and, at the right, the context usage (once
/// the agent reported it).
fn options<'a>(model: &SessionViewModel<'_>) -> Element<'a, Message> {
    let mut options = Row::new().spacing(18).align_y(Alignment::Center);
    if let Some(choice) = &model.model {
        let picker = picker(choice, SessionMessage::SetModel);
        options = options.push(labelled("Model:", container(picker).id(MODEL)));
    }
    if let Some(choice) = &model.effort {
        let picker = picker(choice, SessionMessage::SetEffort);
        options = options.push(labelled("Effort:", container(picker).id(EFFORT)));
    }
    let backend = container(backend_picker(model)).id(BACKEND);
    let auto_allow = toggler(model.auto_allow)
        .label("auto-allow")
        .size(14)
        .spacing(6)
        .text_size(theme::SMALL)
        .style(style::switch)
        .on_toggle(|enabled| Message::Session(SessionMessage::SetAutoAllow(enabled)));
    options = options
        .push(labelled("Backend:", backend))
        .push(container(auto_allow).id(AUTO_ALLOW));
    if model.orchestrator && model.children.iter().any(in_turn) {
        options = options.push(
            button(text("Stop children").size(theme::SMALL))
                .padding([3, 6])
                .style(style::danger_button)
                .on_press(Message::Session(SessionMessage::StopChildren)),
        );
    }
    options = options.push(space::horizontal());
    if let Some((used, size)) = model.usage {
        options = options.push(usage(used, size));
    }
    container(options).padding([0, 4]).into()
}

/// `value` behind the muted `label` that says what it sets.
fn labelled<'a>(label: &'a str, value: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    row![
        text(label).size(theme::SMALL).style(style::muted),
        value.into()
    ]
    .align_y(Alignment::Center)
    .into()
}

/// The context usage: a bar filled as far as `used` of `size` tokens reach, then both
/// counts.
fn usage<'a>(used: u64, size: u64) -> Element<'a, Message> {
    let (width, height) = USAGE_BAR;
    let part = |width: f32, pick: fn(&Tokens) -> iced::Color| {
        container(Space::new())
            .width(width)
            .height(height)
            .style(move |theme: &Theme| container::Style {
                background: Some(pick(theme::tokens(theme)).into()),
                border: Border::default().rounded(height / 2.0),
                ..container::Style::default()
            })
    };
    let filled = f32::from(usage_fill(used, size, width));
    let bar = stack![
        part(f32::from(width), |tokens| tokens.border),
        part(filled, |tokens| tokens.muted_strong)
    ];
    row![
        bar,
        text(tokens_label::usage(used, size))
            .font(theme::MONO)
            .size(theme::SMALL)
            .style(style::muted)
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

/// The configured backends to switch the session to, with the session's own selected.
///
/// While a turn runs the session cannot switch, and iced's pick list has no disabled state,
/// so the backend's name alone stands in for it.
fn backend_picker<'a>(model: &SessionViewModel<'_>) -> Element<'a, Message> {
    let (options, current) = backend_choices(model);
    if model.running() {
        let name = current.map_or_else(|| model.backend.to_string(), |option| option.name);
        return container(text(name).size(theme::SMALL).style(style::soft))
            .padding(PICKER_PADDING)
            .into();
    }
    let configured = current.is_some();
    let picker = pick_list(options, current, |picked: BackendChoice| {
        Message::Session(SessionMessage::SetBackend(picked.id))
    })
    .on_open(Message::Picker(true))
    .on_close(Message::Picker(false))
    .text_size(theme::SMALL)
    .padding(PICKER_PADDING)
    .handle(pick_list::Handle::None)
    .style(bare_picker)
    .menu_style(style::menu);
    // A pick list is as wide as its widest text, so the placeholder is set only when it
    // shows: beside a backend's name it would only push the chevron away.
    if configured {
        with_chevron(picker)
    } else {
        with_chevron(picker.placeholder(format!("{} (not configured)", model.backend)))
    }
}

/// The pick list's entries (the configured backends, in order) and the one the session runs
/// on, which is none when that backend is no longer configured.
fn backend_choices(model: &SessionViewModel<'_>) -> (Vec<BackendChoice>, Option<BackendChoice>) {
    let options: Vec<BackendChoice> = model.backends.iter().map(BackendChoice::from).collect();
    let current = options
        .iter()
        .find(|option| option.id == model.backend)
        .cloned();
    (options, current)
}

/// A picker over `choice`'s values that sends `on_select` with the picked value.
fn picker<'a>(
    choice: &ChoiceView,
    on_select: fn(ConfigValueId) -> SessionMessage,
) -> Element<'a, Message> {
    let options: Vec<Choice> = choice
        .choices
        .iter()
        .map(|option| Choice {
            id: option.id.clone(),
            name: option.name.clone(),
        })
        .collect();
    let current = Choice {
        id: choice.current.clone(),
        name: choice.current_name.clone(),
    };
    let picker = pick_list(options, Some(current), move |picked: Choice| {
        Message::Session(on_select(picked.id))
    })
    .on_open(Message::Picker(true))
    .on_close(Message::Picker(false))
    .text_size(theme::SMALL)
    .padding(PICKER_PADDING)
    .handle(pick_list::Handle::None)
    .style(bare_picker)
    .menu_style(style::menu);
    with_chevron(picker)
}

/// A picker without a frame: only its value, which lights up under the pointer.
fn bare_picker(theme: &Theme, status: pick_list::Status) -> pick_list::Style {
    let tokens = theme::tokens(theme);
    pick_list::Style {
        text_color: if status == pick_list::Status::Active {
            tokens.text_soft
        } else {
            tokens.text
        },
        placeholder_color: tokens.muted,
        handle_color: tokens.muted,
        // The row lies on the window's background, so this fill does not show.
        background: tokens.bg.into(),
        border: Border::default(),
    }
}

#[cfg(test)]
mod tests;
