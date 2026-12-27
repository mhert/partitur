//! The card of an orchestrator's proposed settings for its children: one row per child, which
//! the user edits before approving or rejecting the proposal.
//!
//! Every undecided settings proposal of the current session gets a [`SettingsDraft`] as soon
//! as it shows up ([`make_drafts`]), holding the rows the core started
//! ([`App::settings_start`]). The card is headed `New settings for N children` (`1 child`).
//! Each row names the child's repository and title, `<repository> · <title>`, as the session's
//! tree knows the child (the decided card names it the same way), and under it,
//! for each of backend, model, effort and review that the row changes, `<current> → <new>`:
//! the backend by its configured name, the model and the effort by the name the agent lists,
//! or `agent default`, the review as the split card's switch labels it. A current value that
//! is a change still pending for the child reads `<current> pending`. A row that changes
//! nothing reads `no change`. A row that moves its child to another backend adds `the new
//! agent remembers none of its conversation`, and a row whose child is in a turn adds
//! `applies when its turn ends`.
//!
//! A click on a row opens it into the `Backend`, `Model` and `Effort` pickers and the `Review`
//! switch of the split card ([`settings::pickers`]), under them a dim note for each suggestion
//! the row does not use (`asked for model "opus-9"`), as on the split card; `done` closes it
//! again. Each time the drafts are synced, a suggested model or effort the user did not pick is
//! taken once its list, as the row's child sees it, offers it ([`ConfigureDraft::settle`]). What a row can
//! pick is asked of the core with the child's id, for the backend and model the row sets, and
//! for the ones the child runs, which name its current values; the core learns each row's
//! backend and model from the rows the card reports ([`sync_rows`], through
//! [`App::sync_settings_rows`]), so that a background agent fetches the models a row lacks.
//!
//! Under the card, `Approve` (or Enter while no field has the cursor) hands the rows to
//! [`App::approve_settings`], and `Reject` sends the optional note with
//! [`App::reject_proposal`]; the draft is dropped once the app took the decision, and kept with
//! the reason in the error bar when it refuses. A card whose children were all deleted or
//! archived has no row left: `Approve` is disabled (Enter does nothing) and the card says `no
//! child left to configure`; `Reject` still works. Once decided, the card keeps its header and
//! says `settings approved by you` or `rejected by you`. A rejected card names each child, with
//! the note; an approved card names each child it configured over the settings it got,
//! `<backend> · <model> · <effort> · review <mode>`, and how they reached it (`applied`,
//! `recorded; takes effect when it next starts`, `applies when its turn ends` or `unchanged`).

use iced::widget::Widget as _;
use iced::widget::{Column, button, column, container, row, space, text, text_input};
use iced::{Alignment, Element, Length, Task};
use partitur_core::{
    App, AppError, BackendId, ConfigChoice, ConfigValueId, ConfigureDraft, ConfiguredChild,
    Decision, Entry, NO_CHILD_LEFT, ProposalId, ProposalOptions, ProposedSettings, ReviewMode,
    SessionId, SessionViewModel, SettingsChoice,
};

use super::entries::LINE;
use super::proposal::settings::{self, Ids, Names, Sends, Values, review_slug, value_name};
use super::proposal::{REJECTION_NOTE, dim, field, framed, labelled, table_row};
use super::{SessionMessage, sync_markdown};
use crate::app::{self, Message, State};
use crate::{badge, style, theme};

/// What a row adds when it moves its child to another backend.
const NEW_AGENT: &str = "the new agent remembers none of its conversation";

/// What a row adds when its child is in a turn.
const AFTER_TURN: &str = "applies when its turn ends";

/// What a row says that changes nothing.
const NO_CHANGE: &str = "no change";

/// What names a model or effort left to the agent.
const AGENT_DEFAULT: &str = "agent default";

/// What follows a current value that is a change still pending for the child.
const PENDING: &str = "pending";

/// What the card of an approved proposal says.
const APPROVED: &str = "settings approved by you";

/// What the card of a rejected proposal says.
const REJECTED: &str = "rejected by you";

/// What the card of a superseded proposal says, which a settings proposal never is.
const SUPERSEDED: &str = "superseded before you decided";

/// An undecided settings proposal as the user is editing it on its card: the core's
/// [`ConfigureDraft`] and what only the card knows.
#[derive(Debug)]
pub struct SettingsDraft {
    /// The rows and the note.
    pub(crate) configure: ConfigureDraft,
    /// The row that shows its pickers, if any.
    pub(crate) open: Option<usize>,
    /// What each row can pick, index-aligned with the rows, as the app answered after the
    /// last edit or change.
    pub(crate) options: Vec<RowOptions>,
}

/// What the app offers one row: for the settings the row sets, and for the ones its child
/// runs, which name the current values.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct RowOptions {
    /// For the backend and model the row sets; `None` when the child is gone.
    new: Option<ProposalOptions>,
    /// For the backend and model the child runs; `None` when the child is gone.
    current: Option<ProposalOptions>,
    /// The notes of the suggestions the row does not use.
    notes: Vec<String>,
}

impl SettingsDraft {
    /// A draft of the rows `choices`, as the core started them, every row closed.
    fn new(choices: Vec<SettingsChoice>) -> Self {
        Self {
            configure: ConfigureDraft::from_choices(choices),
            open: None,
            options: Vec::new(),
        }
    }

    /// Asks `app` again what each row can pick.
    fn sync_options(&mut self, app: &App) {
        let configure = &self.configure;
        self.options = configure
            .rows()
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let offered = |backend: &BackendId, model: Option<&ConfigValueId>| {
                    app.proposal_options(&row.child, backend, model).ok()
                };
                RowOptions {
                    new: offered(&row.settings.backend, row.settings.model.as_ref()),
                    current: offered(&row.current.backend, row.current.model.as_ref()),
                    notes: configure.notes(app, index),
                }
            })
            .collect();
    }
}

/// An interaction on a settings card; the row it concerns is given by its position.
#[derive(Debug, Clone, PartialEq)]
pub enum SettingsMessage {
    /// The user clicked a row, which opens into its pickers.
    OpenRow(usize),
    /// The user closed the open row.
    CloseRow,
    /// The user picked the backend of a row.
    SetBackend(usize, BackendId),
    /// The user picked the model of a row, `None` for the agent's default.
    SetModel(usize, Option<ConfigValueId>),
    /// The user picked the effort of a row, `None` for the agent's default.
    SetEffort(usize, Option<ConfigValueId>),
    /// The user picked the review of a row.
    SetReview(usize, ReviewMode),
    /// The user edited the rejection note.
    EditNote(String),
    /// The user approved the proposal with the draft's rows.
    Approve,
    /// The user rejected the proposal with the draft's note.
    Reject,
}

/// Creates a draft for every undecided settings proposal of the current session that has none
/// yet, and drops the current session's drafts whose proposal is no longer undecided. A
/// proposal the core cannot start rows for gets no draft and shows read-only.
pub(super) fn make_drafts(state: &mut State) {
    let Some(model) = state.app.session_view() else {
        return;
    };
    let session = model.id.clone();
    let undecided: Vec<ProposalId> = model
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Settings {
                id, decision: None, ..
            } => Some(id.clone()),
            _ => None,
        })
        .collect();
    state
        .session
        .settings
        .retain(|(owner, id), _| *owner != session || undecided.contains(id));
    for id in undecided {
        let key = (session.clone(), id);
        if state.session.settings.contains_key(&key) {
            continue;
        }
        if let Ok(choices) = state.app.settings_start(&key.0, &key.1) {
            state
                .session
                .settings
                .insert(key, SettingsDraft::new(choices));
        }
    }
}

/// Lets every draft take in how its children changed since, keeping what the user picked:
/// each row's child's current settings, whether they are pending and whether the child is in
/// a turn, as the core starts the rows now, dropping the rows of children that are gone (which
/// closes an open row); then the suggestions agents reported since, as a split card's drafts
/// take them.
pub(super) fn settle(state: &mut State) {
    for ((session, id), draft) in &mut state.session.settings {
        if let Ok(fresh) = state.app.settings_start(session, id)
            && draft.configure.refresh(&fresh)
        {
            draft.open = None;
        }
        draft.configure.settle(&state.app);
    }
}

/// Lets every draft ask the app again what its rows can pick.
pub(super) fn sync_options(state: &mut State) {
    for draft in state.session.settings.values_mut() {
        draft.sync_options(&state.app);
    }
}

/// Tells the core the rows every draft shows, so that the background agents fetch the model
/// lists they lack; called whenever drafts are made, edited or settled. A draft whose proposal
/// is no longer undecided goes with the next [`make_drafts`].
pub(super) fn sync_rows(state: &mut State) {
    for ((session, id), draft) in &state.session.settings {
        // The core refuses only a proposal that is no longer undecided.
        let _undecided = state
            .app
            .sync_settings_rows(session, id, draft.configure.rows());
    }
}

/// The card's header: `New settings for N children`, or `1 child`.
fn header(children: usize) -> String {
    if children == 1 {
        "New settings for 1 child".to_owned()
    } else {
        format!("New settings for {children} children")
    }
}

/// The card of the settings proposal `id` of the session `model`, editing `draft`, over the
/// buttons that decide it.
pub(crate) fn card<'a>(
    model: &SessionViewModel<'_>,
    id: &ProposalId,
    draft: &'a SettingsDraft,
) -> Element<'a, Message> {
    let names = Names::of_backends(&model.backends);
    let rows = draft.configure.rows();
    let last = rows.len().saturating_sub(1);
    let lines = rows.iter().enumerate().map(|(index, row)| {
        let at = At { id, index };
        let options = draft.options.get(index);
        let name = child_name(model, &row.child, &row.title);
        if draft.open == Some(index) {
            form(&at, &name, row, options, &names)
        } else {
            closed_row(&at, &name, row, options, &names, index == last)
        }
    });
    let card = framed(table(header_line(header(rows.len()), None), lines));
    column![card, actions(id, draft, model.away.is_some())]
        .spacing(ACTIONS_GAP)
        .boxed()
}

/// The card of an undecided settings proposal of `children` that has no draft: the header and
/// a row naming each child, which take no clicks and offer no decision.
pub(crate) fn read_only<'a>(
    model: &SessionViewModel<'_>,
    children: &[ProposedSettings],
) -> Element<'a, Message> {
    framed(table(
        header_line(header(children.len()), None),
        named_rows(model, children),
    ))
}

/// The card of a settings proposal of `children` the user decided as `decision`: the header
/// with `settings approved by you` or `rejected by you`, the note of a rejection, and a row
/// naming each child; an approved card names each child it configured over the settings it
/// got, `<backend> · <model> · <effort> · review <mode>` (`agent default` for a model or effort
/// left to the agent, the review as the split card's switch labels it), and how they reached
/// it, in the words of the orchestrator's wake prompt.
pub(crate) fn decided<'a>(
    model: &SessionViewModel<'_>,
    children: &[ProposedSettings],
    decision: &'a Decision,
) -> Element<'a, Message> {
    let (said, note) = match decision {
        Decision::Rejected { note } => (REJECTED, note.as_deref()),
        Decision::Approved(_) | Decision::Configured(_) => (APPROVED, None),
        // A settings proposal is never superseded; this reads as one.
        Decision::Superseded => (SUPERSEDED, None),
    };
    let rows: Vec<Element<'a, Message>> = match decision {
        Decision::Configured(configured) => configured_rows(model, configured).collect(),
        Decision::Rejected { .. } | Decision::Approved(_) | Decision::Superseded => {
            named_rows(model, children).collect()
        }
    };
    let mut card = table(
        header_line(header(children.len()), Some(said)),
        rows.into_iter(),
    );
    if let Some(note) = note {
        card = card
            .push(style::hairline(|tokens| tokens.border_soft))
            .push(
                container(text(note).line_height(LINE).style(style::soft))
                    .padding(ROW_PADDING)
                    .boxed(),
            );
    }
    framed(card)
}

/// The space around a row's content.
const ROW_PADDING: [u16; 2] = [10, 14];

/// The space between the card and the buttons that decide it.
const ACTIONS_GAP: f32 = 14.0;

/// The card's header line: its `title` and, when given, what became of the proposal.
fn header_line(title: String, said: Option<&str>) -> Element<'_, Message> {
    let mut line = row![
        text(title).size(theme::HEADING).font(theme::UI_SEMIBOLD),
        space::horizontal(),
    ]
    .spacing(10)
    .align_y(Alignment::Center);
    if let Some(said) = said {
        line = line.push(text(said).style(style::muted).boxed());
    }
    container(line).padding(ROW_PADDING).boxed()
}

/// The card's `header` over `rows`, parted by hairlines.
fn table<'a>(
    header: Element<'a, Message>,
    rows: impl Iterator<Item = Element<'a, Message>>,
) -> Column<Element<'a, Message>> {
    let mut table = column![header, style::hairline(|tokens| tokens.border)];
    for (index, row) in rows.enumerate() {
        if index > 0 {
            table = table.push(style::hairline(|tokens| tokens.border_soft));
        }
        table = table.push(row);
    }
    table
}

/// A row naming each of `children`, `<repository> · <title>` as the session's tree knows the
/// child, else by its id.
fn named_rows<'a>(
    model: &SessionViewModel<'_>,
    children: &[ProposedSettings],
) -> impl Iterator<Item = Element<'a, Message>> {
    let names: Vec<String> = children
        .iter()
        .map(|proposed| child_name(model, &proposed.child, &proposed.child.to_string()))
        .collect();
    names.into_iter().map(|name| {
        container(text(name).line_height(LINE).font(theme::UI_MEDIUM))
            .padding(ROW_PADDING)
            .width(Length::Fill)
            .boxed()
    })
}

/// A row for each child of `configured`: its name over the settings it got and how they
/// reached it.
fn configured_rows<'a>(
    model: &SessionViewModel<'_>,
    configured: &[ConfiguredChild],
) -> impl Iterator<Item = Element<'a, Message>> {
    let names = Names::of_backends(&model.backends);
    let lines: Vec<(String, String, &str)> = configured
        .iter()
        .map(|child| {
            let settings = &child.settings;
            let or_default = |value: Option<&ConfigValueId>| {
                value.map_or_else(|| AGENT_DEFAULT.to_owned(), ToString::to_string)
            };
            (
                child_name(model, &child.child, &child.title),
                format!(
                    "{} · {} · {} · review {}",
                    names.backend_name(&settings.backend),
                    or_default(settings.model.as_ref()),
                    or_default(settings.effort.as_ref()),
                    settings.review.label()
                ),
                child.outcome.words(),
            )
        })
        .collect();
    lines.into_iter().map(|(name, settings, outcome)| {
        let lines = column![
            text(name).line_height(LINE).font(theme::UI_MEDIUM),
            text(settings).size(theme::SMALL).style(style::soft),
            dim(outcome),
        ]
        .spacing(2);
        container(lines)
            .padding(ROW_PADDING)
            .width(Length::Fill)
            .boxed()
    })
}

/// How both cards name `child`: `<repository> · <title>` as the session's tree knows the
/// child, else `title`.
fn child_name(model: &SessionViewModel<'_>, child: &SessionId, title: &str) -> String {
    model
        .children
        .iter()
        .find(|node| node.id == *child)
        .map_or_else(
            || title.to_owned(),
            |node| named(&node.scope_label, &node.title),
        )
}

/// How a row names its child: `<repository> · <title>`.
fn named(repository: &str, title: &str) -> String {
    format!("{repository} · {title}")
}

/// One row of a card: the card of the proposal `id` and the row's position `index`.
struct At<'i> {
    id: &'i ProposalId,
    index: usize,
}

impl At<'_> {
    /// The id of the row's widget `name`, numbered with the row's position.
    fn widget(&self, name: &str) -> iced::widget::Id {
        widget(self.id, &format!("{name}-{}", self.index))
    }

    /// The message that edits the row with what a picker picked.
    fn send<T: 'static>(&self, edit: fn(usize, T) -> SettingsMessage) -> Box<dyn Fn(T) -> Message> {
        let (id, index) = (self.id.clone(), self.index);
        Box::new(move |value| message(&id, edit(index, value)))
    }
}

/// The closed row `row` of the child the card calls `name`: what it changes, as `options`
/// names the values, or `no change`, then its warnings. A click opens it; `rounded` says that
/// it is the card's last, whose corners follow the card's.
fn closed_row<'a>(
    at: &At<'_>,
    name: &str,
    row: &SettingsChoice,
    options: Option<&RowOptions>,
    names: &Names<'_>,
    rounded: bool,
) -> Element<'a, Message> {
    let mut lines = Column::<Element<'_, Message>>::new().spacing(2).push(
        text(name.to_owned())
            .line_height(LINE)
            .font(theme::UI_MEDIUM)
            .boxed(),
    );
    let changes = changes(row, options, names);
    if changes.is_empty() {
        lines = lines.push(
            text(NO_CHANGE)
                .size(theme::SMALL)
                .style(style::muted)
                .boxed(),
        );
    }
    for (label, change) in changes {
        let change = text(change).size(theme::SMALL).style(style::soft);
        lines = lines.push(labelled(label, change.boxed(), None));
    }
    for warning in warnings(row) {
        lines = lines.push(dim(warning));
    }
    let open = message(at.id, SettingsMessage::OpenRow(at.index));
    container(table_row(row![lines], Some(open), rounded))
        .id(at.widget("row"))
        .boxed()
}

/// The open row `row` of the child the card calls `name`: the split card's pickers over
/// what `options` offers, its warnings and the `done` link that closes it.
fn form<'a>(
    at: &At<'_>,
    name: &str,
    row: &SettingsChoice,
    options: Option<&RowOptions>,
    names: &Names<'_>,
) -> Element<'a, Message> {
    let settings = &row.settings;
    let values = Values {
        backend: &settings.backend,
        model: settings.model.as_ref(),
        effort: settings.effort.as_ref(),
        review: settings.review,
    };
    let sends = Sends {
        backend: Some(at.send(SettingsMessage::SetBackend)),
        model: Some(at.send(SettingsMessage::SetModel)),
        effort: Some(at.send(SettingsMessage::SetEffort)),
        review: Some(at.send(SettingsMessage::SetReview)),
    };
    let widget_of = |name: &str| at.widget(name);
    let review_of = |mode| widget(at.id, &format!("review-{}-{}", at.index, review_slug(mode)));
    let ids = Ids {
        widget: &widget_of,
        review: &review_of,
    };
    let offered = options.and_then(|options| options.new.as_ref());
    let [backend, model, effort, review] = settings::pickers(&values, offered, names, sends, &ids);
    let mut lines = column![
        text(name.to_owned())
            .line_height(LINE)
            .font(theme::UI_MEDIUM),
        labelled("Backend", backend, None),
        labelled("Model", model, None),
        labelled("Effort", effort, None),
        labelled("Review", review, None),
    ]
    .spacing(6);
    let notes = options.map(|options| options.notes.as_slice());
    for note in notes.unwrap_or_default() {
        lines = lines.push(dim(note));
    }
    for warning in warnings(row) {
        lines = lines.push(dim(warning));
    }
    let done = button(text("done").size(theme::SMALL))
        .padding([3, 0])
        .style(style::link_button)
        .on_press(message(at.id, SettingsMessage::CloseRow));
    lines = lines.push(row![space::horizontal(), container(done).id(at.widget("done"))].boxed());
    container(lines).padding(ROW_PADDING).boxed()
}

/// What `row` changes, each as its label and `<current> → <new>`, in the order backend,
/// model, effort, review; the model and the effort named as `options` lists them.
fn changes(
    row: &SettingsChoice,
    options: Option<&RowOptions>,
    names: &Names<'_>,
) -> Vec<(&'static str, String)> {
    let (current, new) = (&row.current, &row.settings);
    let now = options.and_then(|options| options.current.as_ref());
    let then = options.and_then(|options| options.new.as_ref());
    let change = |from: String, to: String| {
        if row.pending {
            format!("{from} {PENDING} → {to}")
        } else {
            format!("{from} → {to}")
        }
    };
    let mut changes = Vec::new();
    if current.backend != new.backend {
        changes.push((
            "Backend",
            change(
                names.backend_name(&current.backend),
                names.backend_name(&new.backend),
            ),
        ));
    }
    if current.model != new.model {
        changes.push((
            "Model",
            change(
                value_name(current.model.as_ref(), models(now), None),
                value_name(new.model.as_ref(), models(then), None),
            ),
        ));
    }
    if current.effort != new.effort {
        changes.push((
            "Effort",
            change(
                value_name(current.effort.as_ref(), efforts(now), None),
                value_name(new.effort.as_ref(), efforts(then), None),
            ),
        ));
    }
    if current.review != new.review {
        changes.push((
            "Review",
            change(
                current.review.label().to_owned(),
                new.review.label().to_owned(),
            ),
        ));
    }
    changes
}

/// The models `options` lists, if known.
fn models(options: Option<&ProposalOptions>) -> Option<&[ConfigChoice]> {
    options?.models.as_deref()
}

/// The efforts `options` lists, if known.
fn efforts(options: Option<&ProposalOptions>) -> Option<&[ConfigChoice]> {
    options?.efforts.as_deref()
}

/// What `row` warns of: that the child's new agent remembers nothing, when the row moves it to
/// another backend, and that the change waits for the child's turn to end, when it changes
/// anything while the child is in a turn.
fn warnings(row: &SettingsChoice) -> Vec<&'static str> {
    let mut warnings = Vec::new();
    if row.current.backend != row.settings.backend {
        warnings.push(NEW_AGENT);
    }
    if row.in_turn && row.current != row.settings {
        warnings.push(AFTER_TURN);
    }
    warnings
}

/// The buttons under the card: `Approve`, the rejection note and `Reject`. A card without a
/// row left has `Approve` disabled and says why, `no child left to configure`. Nothing is decided
/// while the session's host is `away`.
fn actions<'a>(id: &ProposalId, draft: &'a SettingsDraft, away: bool) -> Element<'a, Message> {
    let empty = draft.configure.rows().is_empty();
    let approve = button(
        row![
            text("Approve").font(theme::UI_SEMIBOLD),
            badge::key_cap_on_primary("Enter"),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .padding([7, 16])
    .style(style::primary_button)
    .on_press_maybe((!empty && !away).then(|| message(id, SettingsMessage::Approve)));
    let on_note = id.clone();
    let note = text_input(REJECTION_NOTE, &draft.configure.note)
        .id(widget(id, "note"))
        .on_input(move |note| message(&on_note, SettingsMessage::EditNote(note)))
        // A field without a submit lets Enter through to the window, where it approves the
        // proposal; submitting the note as it is keeps the key in the field.
        .on_submit(message(
            id,
            SettingsMessage::EditNote(draft.configure.note.clone()),
        ))
        .padding([7, 10])
        .style(field);
    let reject = button(text("Reject"))
        .padding([7, 14])
        .style(style::outlined_button)
        .on_press_maybe((!away).then(|| message(id, SettingsMessage::Reject)));
    let buttons = row![approve, note, reject]
        .spacing(10)
        .align_y(Alignment::Center);
    if empty {
        column![buttons, dim(NO_CHILD_LEFT)].spacing(6).boxed()
    } else {
        buttons.boxed()
    }
}

/// Applies `message` to the draft of the current session's settings proposal `id` and returns
/// the follow-up work; a message for a proposal without a draft is ignored. Approving and
/// rejecting go through the core [`App`], which records the decision in the transcript.
pub(crate) fn update(state: &mut State, id: ProposalId, message: SettingsMessage) -> Task<Message> {
    let Some(current) = state.app.current_session() else {
        return Task::none();
    };
    let key = (current.clone(), id.clone());
    let Some(draft) = state.session.settings.get_mut(&key) else {
        return Task::none();
    };
    let app = &state.app;
    let configure = &mut draft.configure;
    match message {
        SettingsMessage::Approve => {
            if configure.rows().is_empty() {
                // Approve is disabled; the card says why.
                return Task::none();
            }
            let rows = configure.choices();
            let decided = state.app.approve_settings(current, id, rows).map(|_| ());
            return decided_by(state, &key, decided);
        }
        SettingsMessage::Reject => {
            let note = configure.rejection_note();
            let decided = state.app.reject_proposal(current, id, note);
            return decided_by(state, &key, decided);
        }
        SettingsMessage::OpenRow(index) => {
            if index < configure.rows().len() {
                draft.open = Some(index);
            }
        }
        SettingsMessage::CloseRow => draft.open = None,
        SettingsMessage::SetBackend(index, backend) => configure.set_backend(app, index, backend),
        SettingsMessage::SetModel(index, model) => configure.set_model(app, index, model),
        SettingsMessage::SetEffort(index, effort) => configure.set_effort(index, effort),
        SettingsMessage::SetReview(index, review) => configure.set_review(index, review),
        SettingsMessage::EditNote(note) => configure.note = note,
    }
    // A row's backend or model may have changed.
    sync_rows(state);
    if let Some(draft) = state.session.settings.get_mut(&key) {
        draft.sync_options(&state.app);
    }
    Task::none()
}

/// Settles the draft `key` after the app took a decision on it: `decided` says whether it did,
/// which drops the draft, or why it refused.
fn decided_by(
    state: &mut State,
    key: &(SessionId, ProposalId),
    decided: Result<(), AppError>,
) -> Task<Message> {
    if app::report(&mut state.error, decided).is_some() {
        state.session.settings.remove(key);
    }
    // The decision is now in the transcript.
    sync_markdown(state);
    Task::none()
}

/// Approves the newest undecided settings proposal of the current session with its draft, as
/// its `Approve` button does; nothing when it has no draft.
pub(super) fn approve_newest(state: &mut State) -> Task<Message> {
    let newest = state.app.session_view().and_then(|model| {
        model.entries.iter().rev().find_map(|entry| match entry {
            Entry::Settings {
                id, decision: None, ..
            } => Some(id.clone()),
            _ => None,
        })
    });
    match newest {
        Some(id) => update(state, id, SettingsMessage::Approve),
        None => Task::none(),
    }
}

/// The id of the widget `name` on the card of the settings proposal `id`.
fn widget(id: &ProposalId, name: &str) -> iced::widget::Id {
    iced::widget::Id::from(format!("settings-{id}-{name}"))
}

/// `message` for the card of the settings proposal `id`.
fn message(id: &ProposalId, message: SettingsMessage) -> Message {
    Message::Session(SessionMessage::Settings(id.clone(), message))
}

#[cfg(test)]
mod tests;
