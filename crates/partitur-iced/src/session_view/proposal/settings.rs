//! The backend, model, effort and review of a child on a proposal's card: the rows of its
//! form that pick them, the notes of the suggestions it could not use, and what its row says
//! of them.
//!
//! What a child can pick depends on the app, which the view does not see, so the draft keeps
//! it for every child ([`RowSettings`]), made anew after every edit and every change the card
//! learns of. The `Backend` picker offers the backends the project allows. The `Model` picker
//! offers `agent default` first, unless the project restricts the backend's models, and then
//! the models the core knows for the backend; without them the model is a frame that shows
//! the child's model, or `agent default`, beside the dim `loading…` while the core's background
//! agent on the backend fetches them, and else beside the hint `models unknown — start a
//! session on <backend> to list them`. The `Effort` picker offers `agent default` and the
//! efforts the core knows for the child's model; without them it is a frame that shows the
//! effort beside `loading…` while the background agent can still fetch them, else beside
//! `efforts unknown`, and while the model is the agent's default, or offers no efforts, a
//! frame that reads `agent default`. The `Review` switch offers its three modes: a child
//! always works in one of the project's repositories, so none is disabled. Under them, each
//! suggestion the child does not use shows as a dim note, such as `asked for model "opus-9"`.
//!
//! On a split's card a dim `from orchestrator` marks each of the four that still equals the
//! orchestrator's: the backend and the review as they are, the model while the backend is the
//! orchestrator's too, and the effort while the model is as well. The card of a proposed
//! session marks none. A child's row names its backend and model, as `<backend> · <model>`,
//! when either differs from the proposer's. The backend, model and effort are compared with
//! the ones the proposer records, as the core says ([`Inherited`]), so a proposer whose agent
//! is not attached, as after a restart, compares the same as one that runs.
//!
//! While the card is locked by its approval each picker is a frame that shows its value, and
//! the switch is disabled.

use iced::widget::Widget as _;
use std::fmt;

use iced::widget::{Column, container, row, text};
use iced::{Alignment, Element};
use partitur_core::{
    App, BackendId, BackendInfo, ChildChoice, ChoiceView, ConfigChoice, ConfigValueId, Inherited,
    ProposalOptions, ReviewMode, SessionId, SessionViewModel,
};

use super::{Edit, LOADING, ProposalMessage, dim, labelled, mark, widget};
use crate::app::Message;
use crate::branch_controls::{frame, switch};
use crate::controls::BackendChoice;
use crate::setting_controls::{framed_list, review_segments, with_frame_chevron};
use crate::{style, theme};

/// What stands for a model or effort the agent picks itself.
pub(crate) const AGENT_DEFAULT: &str = "agent default";

/// What the Effort frame says beside the effort when the model's efforts are not known.
const EFFORTS_UNKNOWN: &str = "efforts unknown";

/// What one child of a card can pick, as the app answered when the draft last asked.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct RowSettings {
    /// The backends, models and efforts the child's row offers; `None` when the proposer is
    /// gone.
    pub(crate) options: Option<ProposalOptions>,
    /// The notes of the suggestions the child does not use.
    pub(crate) notes: Vec<String>,
    /// Which of the child's backend, model and effort equal the proposer's recorded ones.
    pub(crate) inherited: Inherited,
}

impl RowSettings {
    /// What `child` of a card of `session` can pick now.
    pub(crate) fn of(app: &App, session: &SessionId, child: &ChildChoice) -> Self {
        Self {
            options: app
                .proposal_options(session, &child.backend, child.model.as_ref())
                .ok(),
            notes: app.asked_notes(session, child),
            inherited: app.inherited(session, child),
        }
    }
}

/// One entry of the Model or Effort picker: a value, or the agent's default for `None`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Pick {
    id: Option<ConfigValueId>,
    name: String,
}

impl Pick {
    /// The entry that leaves the choice to the agent.
    fn agent_default() -> Self {
        Self {
            id: None,
            name: AGENT_DEFAULT.to_owned(),
        }
    }
}

impl From<&ConfigChoice> for Pick {
    fn from(choice: &ConfigChoice) -> Self {
        Self {
            id: Some(choice.id.clone()),
            name: choice.name.clone(),
        }
    }
}

impl fmt::Display for Pick {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.name)
    }
}

/// The entries of the Model picker of a row that offers `options`: `agent default` first
/// where the project allows it, then the models; `None` when the models are not known.
pub(crate) fn model_entries(options: &ProposalOptions) -> Option<Vec<Pick>> {
    let models = options.models.as_ref()?;
    let default = options.agent_default.then(Pick::agent_default);
    Some(
        default
            .into_iter()
            .chain(models.iter().map(Pick::from))
            .collect(),
    )
}

/// The entries of the Effort picker of a row that offers `options`: `agent default`, then the
/// model's efforts; `None` when they are not known.
fn effort_entries(options: &ProposalOptions) -> Option<Vec<Pick>> {
    let efforts = options.efforts.as_ref()?;
    Some(
        std::iter::once(Pick::agent_default())
            .chain(efforts.iter().map(Pick::from))
            .collect(),
    )
}

/// The names a card gives backends, models and efforts: the configured backends' names, and
/// the names a proposer's own model and effort pickers give its values.
pub(crate) struct Names<'m> {
    model: Option<&'m ChoiceView>,
    effort: Option<&'m ChoiceView>,
    backends: &'m [BackendInfo],
}

impl<'m> Names<'m> {
    /// The names of `backends`, with no proposer's pickers to name models and efforts.
    pub(crate) fn of_backends(backends: &'m [BackendInfo]) -> Self {
        Self {
            model: None,
            effort: None,
            backends,
        }
    }

    /// The name of `backend`, as the configuration has it, else its id.
    pub(crate) fn backend_name(&self, backend: &BackendId) -> String {
        self.backends
            .iter()
            .find(|info| info.id == *backend)
            .map_or_else(|| backend.to_string(), |info| info.name.clone())
    }
}

/// The proposer of a card: its review, which a child's is compared with, and the names it
/// gives a child's values.
pub(super) struct Proposer<'m> {
    names: Names<'m>,
    review: ReviewMode,
    /// Whether the proposer is an orchestrator, whose card marks the values that equal its own.
    marks: bool,
}

impl<'m> Proposer<'m> {
    /// The proposer of the cards of `model`.
    pub(super) fn of(model: &'m SessionViewModel<'_>) -> Self {
        Self {
            names: Names {
                model: model.model.as_ref(),
                effort: model.effort.as_ref(),
                backends: &model.backends,
            },
            review: model.review,
            marks: model.siblings.is_none(),
        }
    }
}

/// The backend, model, effort and review a row's pickers show.
pub(crate) struct Values<'v> {
    pub(crate) backend: &'v BackendId,
    pub(crate) model: Option<&'v ConfigValueId>,
    pub(crate) effort: Option<&'v ConfigValueId>,
    pub(crate) review: ReviewMode,
}

/// What one picker of a row sends with the value picked; `None` while the card takes no input.
pub(crate) type OnPick<T> = Option<Box<dyn Fn(T) -> Message>>;

/// What the pickers of a row send.
pub(crate) struct Sends {
    pub(crate) backend: OnPick<BackendId>,
    pub(crate) model: OnPick<Option<ConfigValueId>>,
    pub(crate) effort: OnPick<Option<ConfigValueId>>,
    pub(crate) review: OnPick<ReviewMode>,
}

/// How a row's pickers are found: the `Backend`, `Model` and `Effort` pickers by `widget` of
/// `backend`, `model` and `effort`, each segment of the `Review` switch by `review` of its mode.
pub(crate) struct Ids<'i> {
    pub(crate) widget: &'i dyn Fn(&str) -> iced::widget::Id,
    pub(crate) review: &'i dyn Fn(ReviewMode) -> iced::widget::Id,
}

/// `send`, boxed for a picker.
pub(crate) fn boxed<T>(send: Option<impl Fn(T) -> Message + 'static>) -> OnPick<T> {
    send.map(|send| Box::new(send) as Box<dyn Fn(T) -> Message>)
}

/// The `Backend`, `Model` and `Effort` pickers and the `Review` switch of a row showing
/// `values`, as `options` offers them and `names` names them, sending what `sends` makes of a
/// pick and found by `ids`.
pub(crate) fn pickers<'a>(
    values: &Values<'_>,
    options: Option<&ProposalOptions>,
    names: &Names<'_>,
    sends: Sends,
    ids: &Ids<'_>,
) -> [Element<'a, Message>; 4] {
    [
        backend_picker(values, options, names, sends.backend, ids),
        model_picker(values, options, names, sends.model, ids),
        effort_picker(values, options, names, sends.effort, ids),
        review_switch(values.review, sends.review, ids),
    ]
}

/// The name of `value` as the row shows it: `agent default` for none, else its name in
/// `listed`, else the proposer's name for it in `own`, else its id.
pub(crate) fn value_name(
    value: Option<&ConfigValueId>,
    listed: Option<&[ConfigChoice]>,
    own: Option<&ChoiceView>,
) -> String {
    let Some(value) = value else {
        return AGENT_DEFAULT.to_owned();
    };
    let named = |choices: &[ConfigChoice]| {
        choices
            .iter()
            .find(|choice| choice.id == *value)
            .map(|choice| choice.name.clone())
    };
    listed
        .and_then(named)
        .or_else(|| {
            own.and_then(|own| {
                (own.current == *value)
                    .then(|| own.current_name.clone())
                    .or_else(|| named(&own.choices))
            })
        })
        .unwrap_or_else(|| value.to_string())
}

/// What the row of `child` says of its backend and model, `<backend> · <model>`; `None` when
/// `settings` says both are the proposer's.
pub(super) fn summary(
    child: &ChildChoice,
    settings: Option<&RowSettings>,
    proposer: &Proposer<'_>,
) -> Option<String> {
    if settings.is_some_and(|settings| settings.inherited.model) {
        return None;
    }
    let models = settings
        .and_then(|settings| settings.options.as_ref())
        .and_then(|options| options.models.as_deref());
    Some(format!(
        "{} · {}",
        proposer.names.backend_name(&child.backend),
        value_name(child.model.as_ref(), models, proposer.names.model)
    ))
}

/// The rows of the form of `child`, as `edit` describes it, that pick its backend, model,
/// effort and review, as `settings` offers them, then the notes of the suggestions it does not
/// use; marked where `settings` says they equal the proposer's, the review where it equals
/// the `proposer`'s.
pub(super) fn rows<'a>(
    edit: &Edit<'_>,
    child: &ChildChoice,
    settings: Option<&RowSettings>,
    proposer: &Proposer<'_>,
) -> Element<'a, Message> {
    let options = settings.and_then(|settings| settings.options.as_ref());
    let inherited = settings
        .map(|settings| settings.inherited)
        .unwrap_or_default();
    let marked = |inherited: bool, name: &str| {
        (proposer.marks && inherited).then(|| mark(Some(edit.widget(&format!("from-{name}")))))
    };
    let values = Values {
        backend: &child.backend,
        model: child.model.as_ref(),
        effort: child.effort.as_ref(),
        review: child.review,
    };
    let sends = Sends {
        backend: boxed(edit.send(ProposalMessage::SetBackend)),
        model: boxed(edit.send(ProposalMessage::SetModel)),
        effort: boxed(edit.send(ProposalMessage::SetEffort)),
        review: boxed(edit.send(ProposalMessage::SetReview)),
    };
    let widget_of = |name: &str| edit.widget(name);
    let review_of = |mode| {
        widget(
            edit.id,
            &format!("review-{}-{}", edit.index, review_slug(mode)),
        )
    };
    let ids = Ids {
        widget: &widget_of,
        review: &review_of,
    };
    let [backend, model, effort, review] = pickers(&values, options, &proposer.names, sends, &ids);
    let mut lines = Column::<Element<'_, Message>>::new()
        .spacing(6)
        .push(labelled(
            "Backend",
            backend,
            marked(inherited.backend, "backend"),
        ))
        .push(labelled("Model", model, marked(inherited.model, "model")))
        .push(labelled(
            "Effort",
            effort,
            marked(inherited.effort, "effort"),
        ))
        .push(labelled(
            "Review",
            review,
            marked(child.review == proposer.review, "review"),
        ));
    for note in settings
        .map(|settings| settings.notes.as_slice())
        .unwrap_or_default()
    {
        lines = lines.push(dim(note));
    }
    lines.boxed()
}

/// The Backend picker of a row showing `values` over the backends `options` offers, found by
/// `backend`; a frame with the backend's name while the card takes no input or the proposer is
/// gone.
fn backend_picker<'a>(
    values: &Values<'_>,
    options: Option<&ProposalOptions>,
    names: &Names<'_>,
    on_pick: OnPick<BackendId>,
    ids: &Ids<'_>,
) -> Element<'a, Message> {
    let current = BackendChoice {
        id: values.backend.clone(),
        name: names.backend_name(values.backend),
    };
    let control = match (options, on_pick) {
        (Some(options), Some(on_pick)) => {
            let offered = options.backends.iter().map(BackendChoice::from).collect();
            picker(offered, current, move |picked: BackendChoice| {
                on_pick(picked.id)
            })
        }
        _ => value_frame(current.name),
    };
    container(control).id((ids.widget)("backend")).boxed()
}

/// The Model picker of a row showing `values` over the models `options` offers, found by
/// `model`; without them a frame with the model's name beside `loading…` while they are
/// fetched, else beside the hint how to make them known, and while the card takes no input a
/// frame with the model's name.
fn model_picker<'a>(
    values: &Values<'_>,
    options: Option<&ProposalOptions>,
    names: &Names<'_>,
    on_pick: OnPick<Option<ConfigValueId>>,
    ids: &Ids<'_>,
) -> Element<'a, Message> {
    let models = options.and_then(|options| options.models.as_deref());
    let name = value_name(values.model, models, names.model);
    let entries = options.and_then(model_entries);
    let control = match (entries, on_pick) {
        (Some(entries), Some(on_pick)) => {
            let current = Pick {
                id: values.model.cloned(),
                name,
            };
            picker(entries, current, move |picked: Pick| on_pick(picked.id))
        }
        (Some(_), None) => value_frame(name),
        (None, _) if options.is_some_and(|options| options.models_loading) => {
            hinted(value_frame(name), LOADING.to_owned())
        }
        (None, _) => {
            let backend = names.backend_name(values.backend);
            hinted(
                value_frame(name),
                format!("models unknown — start a session on {backend} to list them"),
            )
        }
    };
    container(control).id((ids.widget)("model")).boxed()
}

/// The Effort picker of a row showing `values` over the efforts `options` offers for its
/// model, found by `effort`; a frame that reads `agent default` while the model is the
/// agent's default or offers no efforts, without the efforts a frame with the effort's name
/// beside `loading…` while they are fetched, else beside `efforts unknown`, and while the
/// card takes no input a frame with the effort's name.
fn effort_picker<'a>(
    values: &Values<'_>,
    options: Option<&ProposalOptions>,
    names: &Names<'_>,
    on_pick: OnPick<Option<ConfigValueId>>,
    ids: &Ids<'_>,
) -> Element<'a, Message> {
    let efforts = options.and_then(|options| options.efforts.as_deref());
    let name = value_name(values.effort, efforts, names.effort);
    let entries = options.and_then(effort_entries);
    let control = match (entries, on_pick) {
        _ if values.model.is_none() || efforts.is_some_and(<[_]>::is_empty) => {
            value_frame(AGENT_DEFAULT.to_owned())
        }
        (Some(entries), Some(on_pick)) => {
            let current = Pick {
                id: values.effort.cloned(),
                name,
            };
            picker(entries, current, move |picked: Pick| on_pick(picked.id))
        }
        (Some(_), None) => value_frame(name),
        (None, _) if options.is_some_and(|options| options.efforts_loading) => {
            hinted(value_frame(name), LOADING.to_owned())
        }
        (None, _) => hinted(value_frame(name), EFFORTS_UNKNOWN.to_owned()),
    };
    container(control).id((ids.widget)("effort")).boxed()
}

/// The `Review` switch with `review` selected, each segment found by `review` of its mode;
/// disabled while the card takes no input.
fn review_switch<'a>(
    review: ReviewMode,
    on_pick: OnPick<ReviewMode>,
    ids: &Ids<'_>,
) -> Element<'a, Message> {
    switch(&review_segments(true), review, ids.review, on_pick)
}

/// The name a review mode has in the ids of its segments.
pub(crate) fn review_slug(mode: ReviewMode) -> &'static str {
    match mode {
        ReviewMode::None => "none",
        ReviewMode::EachUnit => "each",
        ReviewMode::AtEnd => "end",
    }
}

/// A framed pick list of the card over `options` with `current` selected, in the card's small
/// text; while its menu is open, Escape stops no turn.
fn picker<'a, T>(
    options: Vec<T>,
    current: T,
    on_pick: impl Fn(T) -> Message + 'a,
) -> Element<'a, Message>
where
    T: ToString + PartialEq + Clone + 'a,
{
    let list = framed_list(options, Some(current), on_pick)
        .on_open(Message::Picker(true))
        .on_close(Message::Picker(false))
        .text_size(theme::SMALL);
    with_frame_chevron(list)
}

/// A picker's frame that shows `value`, for a picker that cannot be opened.
fn value_frame<'a>(value: String) -> Element<'a, Message> {
    frame(text(value).size(theme::SMALL).style(style::soft).boxed())
}

/// `control` with the dim `hint` beside it.
fn hinted(control: Element<'_, Message>, hint: String) -> Element<'_, Message> {
    row![control, text(hint).size(theme::SMALL).style(style::dim)]
        .spacing(10)
        .align_y(Alignment::Center)
        .boxed()
}
