//! The Backends section of the settings dialog: one row per backend of `config.toml`.
//!
//! A collapsed row shows the backend's name, a `default` pill for the default one, its
//! command and how many variables it sets, and a warning mark when the command was not found.
//! An expanded row edits the name, the command, the arguments (one field each, with a ✕ and
//! `+ Argument`), the environment (a name and a value each, with a ✕ and `+ Variable`) and
//! whether the thinking is summarized or omitted, and offers *Make default* and *Remove
//! backend*. The text parts debounce like the fields of General and commit the whole backend;
//! a backend is written once it is complete and its command was found.
//!
//! Removing a backend that projects name in their settings first says which projects do and
//! asks again; renaming one says the same under the name. A removal the core refuses, of the
//! default backend or the last one, shows the core's reason on the row.

use iced::widget::Widget as _;
use iced::widget::{Id, Space, button, column, container, row, scrollable, text, text_input};
use iced::{Alignment, Border, Element, Length, Padding, Task, Theme};
use partitur_core::{
    App, BackendDraft, BackendId, BackendPart, EditTarget, SettingsDialog, Thinking,
};

use super::{Editing, SettingsMessage, SettingsUi, begin_edit, finish_commit, not_saved, settle};
use crate::app::{Message, State};
use crate::branch_controls::{PICKER_PADDING, field as input_style, switch};
use crate::icon::{self, Icon};
use crate::theme::Tokens;
use crate::{style, theme};

/// An interaction with the Backends section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendMessage {
    /// The user unfolded the row at this position, or folded the unfolded one for `None`.
    Expand(Option<usize>),
    /// The user asked for a new, empty backend.
    Add,
    /// The user typed into a part of the row at this position.
    Edit(usize, BackendPart, String),
    /// The typing in the row has rested, or the user pressed Enter in it: the row is
    /// committed, unless it was edited again since the generation this message carries.
    Commit(usize, u64),
    /// The user picked the thinking of the row at this position.
    Thinking(usize, Thinking),
    /// The user made the backend the default one.
    MakeDefault(BackendId),
    /// The user asked to remove the backend.
    Remove(BackendId),
    /// The user confirmed removing a backend that projects name.
    ConfirmRemove(BackendId),
}

/// `message` as the dialog's message.
fn msg(message: BackendMessage) -> Message {
    Message::Settings(SettingsMessage::Backend(message))
}

/// Applies `message`; what was typed into another field or row is committed first.
pub(super) fn update(state: &mut State, message: BackendMessage) -> Task<Message> {
    match message {
        BackendMessage::Expand(target) => {
            settle(state);
            state.settings_ui.confirming = None;
            state.settings_ui.expanded = target.and_then(|index| key_at(&state.app, index));
        }
        BackendMessage::Add => {
            settle(state);
            state.app.add_backend();
            let rows = state
                .app
                .settings()
                .map_or(0, |dialog| dialog.backend_drafts().len());
            state.settings_ui.confirming = None;
            state.settings_ui.expanded = rows
                .checked_sub(1)
                .and_then(|last| key_at(&state.app, last));
        }
        BackendMessage::Edit(index, part, value) => {
            let Some(key) = edited_key(state, index, part, &value) else {
                return Task::none();
            };
            return begin_edit(
                state,
                &Editing::Backend(key),
                |app| app.edit_backend(index, part, value),
                |generation| SettingsMessage::Backend(BackendMessage::Commit(index, generation)),
            );
        }
        BackendMessage::Commit(index, generation) => {
            let fallback = key_at(&state.app, index).map(Editing::Backend);
            finish_commit(state, generation, fallback);
        }
        BackendMessage::Thinking(index, thinking) => {
            let ui = &mut state.settings_ui;
            // The row is committed below with its new thinking; committing it twice would
            // look for its command twice.
            let pending = ui.editing.as_ref().is_some_and(|editing| {
                matches!(editing, Editing::Backend(key)
                    if state.app.settings().and_then(|dialog| resolve(dialog, key)) == Some(index))
            });
            if pending {
                ui.editing = None;
                ui.generation = ui.generation.saturating_add(1);
            } else {
                settle(state);
            }
            state.app.set_backend_thinking(index, thinking);
        }
        BackendMessage::MakeDefault(id) => {
            settle(state);
            state.app.make_default(&id);
        }
        BackendMessage::Remove(id) => {
            settle(state);
            if state.app.projects_naming(&id).is_empty() {
                remove(state, &id);
            } else {
                state.settings_ui.confirming = Some(id);
            }
        }
        BackendMessage::ConfirmRemove(id) => {
            settle(state);
            state.settings_ui.confirming = None;
            remove(state, &id);
        }
    }
    Task::none()
}

/// The key of the row at `index`.
fn key_at(app: &App, index: usize) -> Option<RowKey> {
    app.settings().and_then(|dialog| RowKey::of(dialog, index))
}

/// The key of the row at `index` that an edit of `part` to `value` is made on: the unfolded
/// row's key, which learns the name the row is being given, so the row is found again once
/// its write is answered under that name. A name another backend has is not learnt, since the
/// rename would be refused.
fn edited_key(state: &mut State, index: usize, part: BackendPart, value: &str) -> Option<RowKey> {
    let dialog = state.app.settings()?;
    let unfolded = state
        .settings_ui
        .expanded
        .clone()
        .filter(|key| resolve(dialog, key) == Some(index));
    let was_unfolded = unfolded.is_some();
    let mut key = unfolded.or_else(|| RowKey::of(dialog, index))?;
    let taken = dialog
        .values()
        .is_some_and(|values| values.backends.iter().any(|(id, _)| id.as_str() == value));
    if part == BackendPart::Name && !taken {
        key.renamed(value);
    }
    if was_unfolded {
        state.settings_ui.expanded = Some(key.clone());
    }
    Some(key)
}

/// Where a backend row is found again: by the id the backend had, and the names the row was
/// given since, which its write turns into its id; a row that was not written yet by its
/// place among the new rows. A row's position changes when the file is written or read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RowKey {
    /// What the widgets of the row are named after; never changes.
    slug: String,
    /// The ids the row's backend has or will have.
    ids: Vec<String>,
    /// The place among the rows that are not written yet, for a new row.
    fresh: Option<usize>,
}

impl RowKey {
    /// The key of the row at `index`.
    fn of(dialog: &SettingsDialog, index: usize) -> Option<Self> {
        let rows = dialog.backend_drafts();
        let row = rows.get(index)?;
        if let Some(id) = row.original() {
            return Some(Self {
                slug: id.to_string(),
                ids: vec![id.to_string()],
                fresh: None,
            });
        }
        let place = rows
            .iter()
            .take(index)
            .filter(|row| row.original().is_none())
            .count();
        Some(Self {
            slug: format!("new-{place}"),
            ids: Vec::new(),
            fresh: Some(place),
        })
    }

    /// Remembers that the row is being given `name`.
    fn renamed(&mut self, name: &str) {
        if !name.is_empty() && !self.ids.iter().any(|id| id == name) {
            self.ids.push(name.to_owned());
        }
    }
}

/// The position of the row `key` finds, if the row is still there.
pub(super) fn resolve(dialog: &SettingsDialog, key: &RowKey) -> Option<usize> {
    let rows = dialog.backend_drafts();
    rows.iter()
        .position(|row| {
            row.original()
                .is_some_and(|id| key.ids.iter().any(|known| known == id.as_str()))
        })
        .or_else(|| {
            let place = key.fresh?;
            rows.iter()
                .enumerate()
                .filter(|(_, row)| row.original().is_none())
                .nth(place)
                .map(|(index, _)| index)
        })
}

/// Removes the backend `id`, and folds its row unless the core refused, which its row says.
fn remove(state: &mut State, id: &BackendId) {
    state.app.remove_backend(id);
    let refused = state.app.settings().is_some_and(|dialog| {
        dialog
            .backend_drafts()
            .iter()
            .any(|row| row.original() == Some(id) && row.error.is_some())
    });
    if !refused {
        state.settings_ui.expanded = None;
    }
}

/// The section: a row per backend, the unfolded one editable, and the button that adds one.
pub(super) fn view<'a>(
    dialog: &'a SettingsDialog,
    app: &'a App,
    ui: &'a SettingsUi,
    tokens: &Tokens,
) -> Element<'a, Message> {
    let editable = dialog.editable(EditTarget::Backends);
    let mut rows = iced::widget::Column::<Element<'_, Message>>::new().spacing(4);
    let unfolded = ui
        .expanded
        .as_ref()
        .and_then(|key| resolve(dialog, key).map(|index| (index, key.slug.as_str())));
    for (index, draft) in dialog.backend_drafts().iter().enumerate() {
        let slug = unfolded
            .filter(|(open, _)| *open == index)
            .map(|(_, slug)| slug);
        rows = rows.push(header(dialog, draft, index, slug.is_some(), tokens));
        if let Some(slug) = slug {
            rows = rows.push(editor(dialog, app, ui, draft, (index, slug), editable));
        }
    }
    if dialog.backend_drafts().is_empty() && dialog.values().is_some() {
        rows = rows.push(
            text(
                "The file defines no backend; the built-in one is used and kept when you add one.",
            )
            .size(theme::SMALL)
            .style(style::muted)
            .boxed(),
        );
    }
    let add = container(
        button(text("+ Add backend").size(theme::SMALL))
            .padding([2, 10])
            .style(style::outlined_button)
            .on_press_maybe(editable.then_some(msg(BackendMessage::Add))),
    )
    .id(Id::from("backend-add"));
    column![
        scrollable(container(rows).padding([0, 12]))
            .smooth_scroll(false)
            .width(Length::Fill)
            .height(Length::Fill),
        add
    ]
    .spacing(8)
    .boxed()
}

/// The collapsed row of `draft`: the fold mark, name, `default` pill, command and
/// variables, and the warning mark of a command that was not found.
fn header<'a>(
    dialog: &SettingsDialog,
    draft: &BackendDraft,
    index: usize,
    open: bool,
    tokens: &Tokens,
) -> Element<'a, Message> {
    let values = dialog.values();
    let is_default = draft
        .original()
        .is_some_and(|id| values.is_some_and(|values| values.default.as_ref() == Some(id)));
    let unresolved = draft
        .original()
        .is_some_and(|id| values.is_some_and(|values| values.unresolved.contains(id)));
    let name = if draft.name.is_empty() {
        "new backend".to_owned()
    } else {
        draft.name.clone()
    };
    let mark = if open {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    let mut line = row![
        icon::icon(mark, |tokens| tokens.muted),
        text(name).size(theme::SMALL).font(theme::UI_SEMIBOLD),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    if is_default {
        let tint = tokens.done;
        line = line.push(
            container(
                text("default")
                    .size(theme::TINY)
                    .style(style::ink(|tokens| tokens.done.fg)),
            )
            .padding([1, 6])
            .style(move |_: &Theme| container::Style {
                background: Some(tint.bg.into()),
                border: Border::default().rounded(8),
                ..container::Style::default()
            })
            .boxed(),
        );
    }
    line = line.push(Space::new().width(Length::Fill).boxed()).push(
        text(summary(draft))
            .size(theme::SMALL)
            .font(theme::MONO)
            .style(style::muted)
            .boxed(),
    );
    if unresolved {
        line = line.push(
            text("⚠ not found")
                .size(theme::SMALL)
                .style(style::ink(|tokens| tokens.asks_you.fg))
                .boxed(),
        );
    }
    let target = if open { None } else { Some(index) };
    container(
        button(line)
            .width(Length::Fill)
            .padding([6, 10])
            .style(if open {
                style::selected_row_button
            } else {
                style::row_button
            })
            .on_press(msg(BackendMessage::Expand(target))),
    )
    .id(Id::from(format!("backend-{index}")))
    .boxed()
}

/// The command of `draft` with its arguments and how many variables it sets, in short.
fn summary(draft: &BackendDraft) -> String {
    let mut parts = vec![draft.command.clone()];
    parts.extend(draft.args.iter().filter(|arg| !arg.is_empty()).cloned());
    let command = parts.join(" ");
    let variables = draft
        .env
        .iter()
        .filter(|(key, value)| !key.is_empty() || !value.is_empty())
        .count();
    match variables {
        0 => command,
        count => format!("{command} · {count} env"),
    }
}

/// What the parts of the unfolded row at `index` need to draw themselves.
#[derive(Clone)]
struct Unfolded {
    /// The row's position.
    index: usize,
    /// What the row's widgets are named after.
    slug: String,
    /// The generation a commit by Enter carries.
    generation: u64,
    /// Whether the core lets the backends be edited now.
    editable: bool,
}

impl Unfolded {
    /// The text field showing `value`, found by `id`, that edits `part` of the row.
    fn input<'a>(
        &self,
        placeholder: &'static str,
        value: &'a str,
        id: String,
        part: BackendPart,
    ) -> Element<'a, Message> {
        let Self {
            index,
            generation,
            editable,
            ..
        } = *self;
        text_input(placeholder, value)
            .id(Id::from(id))
            .on_input_maybe(
                editable.then_some(move |value| msg(BackendMessage::Edit(index, part, value))),
            )
            .on_submit_maybe(editable.then_some(msg(BackendMessage::Commit(index, generation))))
            .width(Length::Fill)
            .padding(PICKER_PADDING)
            .size(theme::SMALL)
            .font(theme::MONO)
            .style(input_style)
            .boxed()
    }

    /// The id of the widget `name` of the row.
    fn id(&self, name: &str) -> String {
        format!("backend-{}-{name}", self.slug)
    }

    /// The message that adds or removes an argument or a variable, `None` while the backends
    /// cannot be edited.
    fn change(&self, part: BackendPart) -> Option<Message> {
        self.editable
            .then(|| msg(BackendMessage::Edit(self.index, part, String::new())))
    }
}

/// The unfolded row at `index`: every part of `draft` as a field, then the actions.
fn editor<'a>(
    dialog: &SettingsDialog,
    app: &App,
    ui: &SettingsUi,
    draft: &'a BackendDraft,
    (index, slug): (usize, &str),
    editable: bool,
) -> Element<'a, Message> {
    let at = Unfolded {
        index,
        slug: slug.to_owned(),
        generation: ui.generation,
        editable,
    };
    let mut body = column![
        name_part(app, draft, &at),
        column![
            label("Command"),
            at.input(
                "command",
                &draft.command,
                at.id("command"),
                BackendPart::Command,
            ),
        ]
        .spacing(4),
        arguments_part(draft, &at),
        environment_part(draft, &at),
        thinking_part(draft, &at),
    ]
    .spacing(10);
    body = body.push(actions(dialog, app, ui, draft, &at));
    if let Some(error) = &draft.error {
        // A row that says what the file says was refused something else than its text.
        let shown = if draft.changed() {
            not_saved(error)
        } else {
            error.clone()
        };
        body = body.push(
            text(shown)
                .size(theme::SMALL)
                .style(style::ink(|tokens| tokens.failed.fg))
                .boxed(),
        );
    }
    container(body)
        .padding(Padding {
            top: 4.0,
            right: 10.0,
            bottom: 10.0,
            left: 26.0,
        })
        .boxed()
}

/// The name field, and under it what a rename does to the projects that name the backend.
fn name_part<'a>(app: &App, draft: &'a BackendDraft, at: &Unfolded) -> Element<'a, Message> {
    let mut name = column![
        label("Name"),
        at.input("name", &draft.name, at.id("name"), BackendPart::Name,),
    ]
    .spacing(4);
    if let Some(id) = draft.original().filter(|id| draft.name != id.as_str()) {
        let names = app.projects_naming(id);
        if !names.is_empty() {
            name = name.push(notice(format!(
                "Projects {} name this backend in their settings, which will then be invalid.",
                names.join(", ")
            )));
        }
    }
    name.boxed()
}

/// The arguments, one field each with its ✕, and the button that adds one.
fn arguments_part<'a>(draft: &'a BackendDraft, at: &Unfolded) -> Element<'a, Message> {
    let mut args = column![label("Arguments")].spacing(4);
    for (position, arg) in draft.args.iter().enumerate() {
        args = args.push(
            row![
                at.input(
                    "argument",
                    arg,
                    at.id(&format!("arg-{position}")),
                    BackendPart::Args(position),
                ),
                remove_mark(
                    at.id(&format!("arg-{position}-remove")),
                    at.change(BackendPart::RemoveArg(position)),
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .boxed(),
        );
    }
    args.push(add_button(
        "+ Argument",
        at.id("add-arg"),
        at.change(BackendPart::AddArg),
    ))
    .boxed()
}

/// The variables, a name and a value each with its ✕, and the button that adds one.
fn environment_part<'a>(draft: &'a BackendDraft, at: &Unfolded) -> Element<'a, Message> {
    let mut env = column![label("Environment")].spacing(4);
    for (position, (key, value)) in draft.env.iter().enumerate() {
        env = env.push(
            row![
                at.input(
                    "NAME",
                    key,
                    at.id(&format!("env-{position}-key")),
                    BackendPart::EnvKey(position),
                ),
                at.input(
                    "value",
                    value,
                    at.id(&format!("env-{position}-value")),
                    BackendPart::EnvValue(position),
                ),
                remove_mark(
                    at.id(&format!("env-{position}-remove")),
                    at.change(BackendPart::RemoveEnv(position)),
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .boxed(),
        );
    }
    env.push(add_button(
        "+ Variable",
        at.id("add-env"),
        at.change(BackendPart::AddEnv),
    ))
    .boxed()
}

/// The switch between summarized and omitted thinking.
fn thinking_part<'a>(draft: &BackendDraft, at: &Unfolded) -> Element<'a, Message> {
    let Unfolded {
        index, editable, ..
    } = *at;
    let slug = at.slug.clone();
    let segments = [
        (Thinking::Summarized, "Summarized", !editable),
        (Thinking::Omitted, "Omitted", !editable),
    ];
    let thinking = switch(
        &segments,
        draft.thinking,
        move |thinking| {
            Id::from(format!(
                "backend-{slug}-thinking-{}",
                match thinking {
                    Thinking::Summarized => "summarized",
                    Thinking::Omitted => "omitted",
                }
            ))
        },
        Some(move |thinking| msg(BackendMessage::Thinking(index, thinking))),
    );
    column![label("Thinking"), thinking].spacing(4).boxed()
}

/// The buttons *Make default* and *Remove backend* of a backend the file has, or in place of
/// the second the question that asks to confirm its removal.
fn actions<'a>(
    dialog: &SettingsDialog,
    app: &App,
    ui: &SettingsUi,
    draft: &BackendDraft,
    at: &Unfolded,
) -> Element<'a, Message> {
    let editable = at.editable;
    let Some(id) = draft.original().cloned() else {
        return Space::new().boxed();
    };
    let is_default = dialog
        .values()
        .is_some_and(|values| values.default.as_ref() == Some(&id));
    let mut line = iced::widget::Row::<Element<'_, Message>>::new()
        .spacing(8)
        .align_y(Alignment::Center);
    if !is_default {
        line = line.push(
            container(
                button(text("Make default").size(theme::SMALL))
                    .padding([2, 10])
                    .style(style::outlined_button)
                    .on_press_maybe(editable.then(|| msg(BackendMessage::MakeDefault(id.clone())))),
            )
            .id(Id::from(at.id("make-default")))
            .boxed(),
        );
    }
    if ui.confirming.as_ref() == Some(&id) {
        let names = app.projects_naming(&id);
        return column![
            line,
            notice(format!(
                "Projects {} name this backend in their settings, which will then be invalid. Remove anyway?",
                names.join(", ")
            )),
            container(
                button(text("Remove anyway").size(theme::SMALL))
                    .padding([2, 10])
                    .style(style::danger_button)
                    .on_press_maybe(editable.then(|| msg(BackendMessage::ConfirmRemove(id)))),
            )
            .id(Id::from(at.id("confirm-remove"))),
        ]
        .spacing(6)
        .boxed();
    }
    line = line.push(
        container(
            button(text("Remove backend").size(theme::SMALL))
                .padding([2, 10])
                .style(style::danger_button)
                .on_press_maybe(editable.then(|| msg(BackendMessage::Remove(id)))),
        )
        .id(Id::from(at.id("remove")))
        .boxed(),
    );
    line.boxed()
}

/// A part's heading.
fn label<'a>(label: &'static str) -> Element<'a, Message> {
    text(label)
        .size(theme::SMALL)
        .font(theme::UI_SEMIBOLD)
        .boxed()
}

/// A note about projects, in the colour of what waits for the user.
fn notice<'a>(note: String) -> Element<'a, Message> {
    text(note)
        .size(theme::SMALL)
        .style(style::ink(|tokens| tokens.asks_you.fg))
        .boxed()
}

/// The ✕ that removes an argument or a variable, found by `id`.
fn remove_mark<'a>(id: String, on_press: Option<Message>) -> Element<'a, Message> {
    container(
        button(icon::centered(Icon::Close, |theme, status| {
            let tokens = theme::tokens(theme);
            match status {
                iced::widget::svg::Status::Hovered => tokens.text,
                iced::widget::svg::Status::Idle => tokens.muted,
            }
        }))
        .width(24)
        .height(24)
        .padding(0)
        .style(style::row_button)
        .on_press_maybe(on_press),
    )
    .id(Id::from(id))
    .boxed()
}

/// The small button `label` that adds an argument or a variable, found by `id`.
fn add_button<'a>(
    label: &'static str,
    id: String,
    on_press: Option<Message>,
) -> Element<'a, Message> {
    container(
        button(text(label).size(theme::SMALL))
            .padding([2, 10])
            .style(style::outlined_button)
            .on_press_maybe(on_press),
    )
    .id(Id::from(id))
    .boxed()
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use std::collections::BTreeMap;

    use crate::test_support::simulator;
    use partitur_core::testing::{ConfigCall, MemoryStore};
    use partitur_core::{BackendEntry, SettingField};
    use partitur_core::{
        ConfigEdit, ConfigEvent, ConfigSnapshot, ConfigValues, Level, ProjectSettings,
    };

    use super::super::tests::{Opened, opened_with, valid};
    use super::*;
    use crate::app::{update as app_update, view as app_view};
    use crate::settings_sheet::{COMMIT_AFTER, Page, Section};
    use crate::test_support::{backend_id, plain_on};

    fn entry(command: &str) -> BackendEntry {
        BackendEntry {
            command: command.to_owned(),
            args: vec!["--acp".to_owned()],
            env: BTreeMap::from([("KEY".to_owned(), "value".to_owned())]),
            thinking: Thinking::Summarized,
        }
    }

    /// A file with `claude-main` (the default) and `claude-work`.
    fn file(fingerprint: u64) -> ConfigSnapshot {
        let base = valid(fingerprint);
        ConfigSnapshot {
            values: ConfigValues {
                default: Some(backend_id("claude-main")),
                backends: vec![
                    (backend_id("claude-main"), entry("claude-main-acp")),
                    (backend_id("claude-work"), entry("claude-work-acp")),
                ],
                ..base.values.clone()
            },
            ..base
        }
    }

    /// The dialog on [`file`], the Backends section shown and the row at `row` unfolded.
    fn on_backends(row: Option<usize>) -> Opened {
        let mut open = opened_with(Ok(file(1)));
        open.send(SettingsMessage::Page(Page::App(Section::Backends)));
        open.send(SettingsMessage::Backend(BackendMessage::Expand(row)));
        open
    }

    /// Scrolls the section's pane to its end, over its middle, so the controls at the bottom of
    /// an unfolded row can be reached.
    fn scroll_down(ui: &mut iced_test::Simulator<'_, Message>) {
        ui.point_at(iced::Point::new(500.0, 400.0));
        let _ = ui.simulate([iced::Event::Mouse(iced::mouse::Event::WheelScrolled {
            delta: iced::mouse::ScrollDelta::Lines { x: 0.0, y: -30.0 },
        })]);
    }

    fn backend_send(open: &mut Opened, message: BackendMessage) {
        open.send(SettingsMessage::Backend(message));
    }

    fn checks(open: &Opened) -> Vec<String> {
        open.port
            .calls()
            .into_iter()
            .filter_map(|call| match call {
                ConfigCall::Check(_, command) => Some(command),
                _ => None,
            })
            .collect()
    }

    fn answer_check(open: &mut Opened, found: bool) {
        let (request, command) = open
            .port
            .calls()
            .into_iter()
            .rev()
            .find_map(|call| match call {
                ConfigCall::Check(request, command) => Some((request, command)),
                _ => None,
            })
            .unwrap();
        let _task = app_update(
            &mut open.plain.state,
            Message::Config(Box::new(ConfigEvent::CommandChecked {
                request,
                command,
                found,
            })),
        );
    }

    /// The position of the unfolded row.
    fn unfolded(open: &Opened) -> Option<usize> {
        let key = open.plain.state.settings_ui.expanded.as_ref()?;
        resolve(open.dialog(), key)
    }

    fn answer_written(open: &mut Opened, snapshot: ConfigSnapshot) {
        let request = open
            .port
            .calls()
            .into_iter()
            .rev()
            .find_map(|call| match call {
                ConfigCall::Write(request, _, _) => Some(request),
                _ => None,
            })
            .unwrap();
        let _task = app_update(
            &mut open.plain.state,
            Message::Config(Box::new(ConfigEvent::Written { request, snapshot })),
        );
    }

    #[test]
    fn a_renamed_row_stays_the_unfolded_one_after_its_write() {
        let mut open = on_backends(Some(0));
        assert_eq!(unfolded(&open), Some(0));
        for typed in ["z", "ze", "zeta"] {
            backend_send(
                &mut open,
                BackendMessage::Edit(0, BackendPart::Name, typed.into()),
            );
        }
        backend_send(&mut open, BackendMessage::Commit(0, 3));
        answer_check(&mut open, true);
        assert!(matches!(
            open.writes().as_slice(),
            [ConfigEdit::PutBackend { id, .. }] if id.as_str() == "zeta"
        ));

        // The write reorders the rows: `zeta` sorts after `claude-work`.
        let mut written = file(2);
        written.values.default = Some(backend_id("claude-work"));
        written.values.backends = vec![
            (backend_id("claude-work"), entry("claude-work-acp")),
            (backend_id("zeta"), entry("claude-main-acp")),
        ];
        answer_written(&mut open, written);

        let names: Vec<_> = open
            .dialog()
            .backend_drafts()
            .iter()
            .map(|row| row.name.clone())
            .collect();
        assert_eq!(names, ["claude-work", "zeta"]);
        assert_eq!(unfolded(&open), Some(1));
        let mut ui = simulator(app_view(&open.plain.state));
        assert!(ui.find(Id::new("backend-claude-main-name")).is_ok());
        drop(ui);

        // A later edit goes to the same backend, and so does a commit made for the position
        // the row had when the typing began.
        backend_send(
            &mut open,
            BackendMessage::Edit(1, BackendPart::Command, "other-acp".into()),
        );
        let generation = open.plain.state.settings_ui.generation;
        backend_send(&mut open, BackendMessage::Commit(0, generation));
        assert_eq!(checks(&open), ["claude-main-acp", "other-acp"]);
        assert_eq!(open.dialog().backend_drafts()[1].command, "other-acp");
    }

    #[test]
    fn a_pending_edit_follows_its_row_when_the_rows_move() {
        let mut open = on_backends(Some(0));
        backend_send(
            &mut open,
            BackendMessage::Edit(0, BackendPart::Command, "other-acp".into()),
        );
        // The file is read again with `claude-main` second.
        let mut moved = file(2);
        moved.values.backends = vec![
            (backend_id("aaa"), entry("aaa-acp")),
            (backend_id("claude-main"), entry("claude-main-acp")),
            (backend_id("claude-work"), entry("claude-work-acp")),
        ];
        open.send(SettingsMessage::Reload);
        let request = match open.port.calls().last() {
            Some(ConfigCall::Read(request)) => *request,
            other => panic!("expected a read, got {other:?}"),
        };
        let _task = app_update(
            &mut open.plain.state,
            Message::Config(Box::new(ConfigEvent::Read {
                request,
                outcome: Ok(moved),
            })),
        );
        assert_eq!(unfolded(&open), Some(1));
    }

    #[test]
    fn a_backend_expands_to_edit() {
        let open = on_backends(None);
        let mut ui = simulator(app_view(&open.plain.state));
        assert!(ui.find("claude-main").is_ok());
        assert!(ui.find("default").is_ok());
        assert!(ui.find("claude-main-acp --acp · 1 env").is_ok());
        assert!(ui.find("Command").is_err());
        ui.click(Id::new("backend-1")).unwrap();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [msg(BackendMessage::Expand(Some(1)))]
        );

        let mut open = open;
        backend_send(&mut open, BackendMessage::Expand(Some(1)));
        let mut ui = simulator(app_view(&open.plain.state));
        for part in ["Name", "Command", "Arguments", "Environment", "Thinking"] {
            assert!(ui.find(part).is_ok(), "{part}");
        }
        for (id, shown) in [
            ("backend-claude-work-name", "claude-work"),
            ("backend-claude-work-command", "claude-work-acp"),
            ("backend-claude-work-arg-0", "--acp"),
            ("backend-claude-work-env-0-key", "KEY"),
            ("backend-claude-work-env-0-value", "value"),
        ] {
            let _ = id;
            assert!(ui.find(shown).is_ok(), "{shown}");
        }
        assert!(ui.find("+ Argument").is_ok());
        assert!(ui.find("+ Variable").is_ok());
        assert!(ui.find("Summarized").is_ok());
        assert!(ui.find("Omitted").is_ok());
        assert!(ui.find("Make default").is_ok());
        assert!(ui.find("Remove backend").is_ok());

        ui.click(Id::new("backend-claude-work-command")).unwrap();
        let _ = ui.typewrite("x");
        let _ = ui.tap_key(iced::keyboard::key::Named::Enter);
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [
                msg(BackendMessage::Edit(
                    1,
                    BackendPart::Command,
                    "claude-work-acpx".into()
                )),
                msg(BackendMessage::Commit(1, 0)),
            ]
        );
    }

    #[test]
    fn the_parts_of_a_row_send_their_edits() {
        let open = on_backends(Some(0));
        for (id, expected) in [
            ("backend-claude-main-add-arg", BackendPart::AddArg),
            (
                "backend-claude-main-arg-0-remove",
                BackendPart::RemoveArg(0),
            ),
            ("backend-claude-main-add-env", BackendPart::AddEnv),
            (
                "backend-claude-main-env-0-remove",
                BackendPart::RemoveEnv(0),
            ),
        ] {
            let mut ui = simulator(app_view(&open.plain.state));
            scroll_down(&mut ui);
            ui.click(Id::new(id)).unwrap();
            assert_eq!(
                ui.into_messages().collect::<Vec<_>>(),
                [msg(BackendMessage::Edit(0, expected, String::new()))],
                "{id}"
            );
        }
        let mut ui = simulator(app_view(&open.plain.state));
        scroll_down(&mut ui);
        ui.click(Id::new("backend-claude-main-thinking-omitted"))
            .unwrap();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [msg(BackendMessage::Thinking(0, Thinking::Omitted))]
        );
        let mut ui = simulator(app_view(&open.plain.state));
        ui.click(Id::from("backend-add")).unwrap();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [msg(BackendMessage::Add)]
        );
    }

    #[test]
    fn editing_a_row_writes_it_once_its_command_is_found() {
        let mut open = on_backends(Some(1));
        backend_send(
            &mut open,
            BackendMessage::Edit(1, BackendPart::Command, "other-acp".into()),
        );
        assert_eq!(open.plain.state.settings_ui.generation, 1);
        backend_send(&mut open, BackendMessage::Commit(1, 1));
        assert_eq!(checks(&open), ["other-acp"]);
        answer_check(&mut open, true);
        assert!(matches!(
            open.writes().as_slice(),
            [ConfigEdit::PutBackend { id, .. }] if id.as_str() == "claude-work"
        ));
        // The scheduled commit of the same typing is spent.
        backend_send(&mut open, BackendMessage::Commit(1, 1));
        assert_eq!(checks(&open).len(), 1);
    }

    #[test]
    fn an_unfound_command_shows_not_saved() {
        let mut open = on_backends(Some(1));
        backend_send(
            &mut open,
            BackendMessage::Edit(1, BackendPart::Command, "missing-acp".into()),
        );
        backend_send(&mut open, BackendMessage::Commit(1, 1));
        answer_check(&mut open, false);

        let mut ui = simulator(app_view(&open.plain.state));
        assert!(ui.find("not found on PATH — not saved").is_ok());
        assert!(open.writes().is_empty());
        assert!(open.flags(Section::Backends));
    }

    #[test]
    fn an_invalid_row_says_why_it_is_not_saved() {
        let mut open = on_backends(Some(1));
        backend_send(
            &mut open,
            BackendMessage::Edit(1, BackendPart::Command, String::new()),
        );
        backend_send(&mut open, BackendMessage::Commit(1, 1));
        let mut ui = simulator(app_view(&open.plain.state));
        assert!(ui.find("a backend needs a command — not saved").is_ok());
    }

    #[test]
    fn closing_inside_the_debounce_window_commits_a_pending_backend_edit() {
        for leave in [
            SettingsMessage::Close,
            SettingsMessage::Page(Page::App(Section::General)),
            SettingsMessage::Reload,
            SettingsMessage::Backend(BackendMessage::Expand(Some(0))),
            SettingsMessage::Backend(BackendMessage::Add),
            SettingsMessage::Backend(BackendMessage::MakeDefault(backend_id("claude-work"))),
            SettingsMessage::Backend(BackendMessage::Remove(backend_id("claude-main"))),
            SettingsMessage::Edit(SettingField::LinkOpener, "firefox".into()),
        ] {
            let mut open = on_backends(Some(1));
            backend_send(
                &mut open,
                BackendMessage::Edit(1, BackendPart::Command, "other-acp".into()),
            );
            assert!(checks(&open).is_empty());

            open.send(leave.clone());

            assert_eq!(checks(&open), ["other-acp"], "{leave:?}");
        }
    }

    #[test]
    fn a_backend_edit_commits_when_a_field_is_edited_and_the_reverse() {
        let mut open = on_backends(Some(1));
        backend_send(
            &mut open,
            BackendMessage::Edit(1, BackendPart::Command, "other-acp".into()),
        );
        backend_send(
            &mut open,
            BackendMessage::Edit(1, BackendPart::Name, "renamed".into()),
        );
        assert!(
            checks(&open).is_empty(),
            "the same row commits nothing early"
        );
        open.send(SettingsMessage::Edit(SettingField::LinkOpener, "a".into()));
        assert_eq!(checks(&open), ["other-acp"]);

        let mut open = on_backends(Some(0));
        open.send(SettingsMessage::Edit(SettingField::LinkOpener, "ab".into()));
        backend_send(
            &mut open,
            BackendMessage::Edit(0, BackendPart::Command, "x".into()),
        );
        assert_eq!(open.writes(), [ConfigEdit::LinkOpener(Some("ab".into()))]);
    }

    #[test]
    fn thinking_commits_the_row_once() {
        let mut open = on_backends(Some(1));
        backend_send(
            &mut open,
            BackendMessage::Edit(1, BackendPart::Command, "other-acp".into()),
        );
        backend_send(&mut open, BackendMessage::Thinking(1, Thinking::Omitted));
        assert_eq!(checks(&open), ["other-acp"]);
        assert_eq!(
            open.dialog().backend_drafts()[1].thinking,
            Thinking::Omitted
        );
        answer_check(&mut open, true);
        assert!(matches!(
            open.writes().as_slice(),
            [ConfigEdit::PutBackend { entry, .. }] if entry.thinking == Thinking::Omitted
        ));

        let mut open = on_backends(Some(0));
        backend_send(&mut open, BackendMessage::Thinking(0, Thinking::Omitted));
        assert_eq!(checks(&open), ["claude-main-acp"]);
    }

    #[test]
    fn the_edit_schedules_its_commit_after_the_delay() {
        let mut open = on_backends(Some(1));
        let task = app_update(
            &mut open.plain.state,
            Message::Settings(SettingsMessage::Backend(BackendMessage::Edit(
                1,
                BackendPart::Name,
                "x".into(),
            ))),
        );
        assert_eq!(task.units(), 1);
        assert_eq!(COMMIT_AFTER, std::time::Duration::from_millis(500));
    }

    #[test]
    fn add_backend_opens_a_blank_row() {
        let mut open = on_backends(None);
        backend_send(&mut open, BackendMessage::Add);

        assert_eq!(open.dialog().backend_drafts().len(), 3);
        assert_eq!(unfolded(&open), Some(2));
        let blank = &open.dialog().backend_drafts()[2];
        assert_eq!((blank.name.as_str(), blank.command.as_str()), ("", ""));
        let mut ui = simulator(app_view(&open.plain.state));
        assert!(ui.find("new backend").is_ok());
        ui.click(Id::new("backend-new-0-name")).unwrap();
        let _ = ui.typewrite("b");
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [msg(BackendMessage::Edit(2, BackendPart::Name, "b".into()))]
        );
        // A new row has nothing to make the default or remove yet.
        let mut ui = simulator(app_view(&open.plain.state));
        assert!(ui.find("Make default").is_err());
        assert!(ui.find("Remove backend").is_err());
    }

    /// An opened dialog on [`file`] in a window whose project names `claude-work`.
    fn naming_work() -> Opened {
        let store = MemoryStore::new();
        let mut settings = ProjectSettings::default();
        settings
            .project
            .set_list(Level::Project, "backends", &["claude-work".to_owned()])
            .unwrap();
        store.set_default_settings(settings);
        let mut plain = plain_on(store);
        let port = partitur_core::testing::ScriptedConfigFile::new();
        plain.state.app.set_config_file(Box::new(port.clone()));
        let mut open = Opened { plain, port };
        open.send(SettingsMessage::Open);
        let request = match open.port.calls().last() {
            Some(ConfigCall::Read(request)) => *request,
            other => panic!("expected a read, got {other:?}"),
        };
        let _task = app_update(
            &mut open.plain.state,
            Message::Config(Box::new(ConfigEvent::Read {
                request,
                outcome: Ok(file(1)),
            })),
        );
        open.send(SettingsMessage::Page(Page::App(Section::Backends)));
        backend_send(&mut open, BackendMessage::Expand(Some(1)));
        open
    }

    #[test]
    fn removing_a_named_backend_asks_first() {
        let mut open = naming_work();
        assert!(
            !open
                .plain
                .state
                .app
                .projects_naming(&backend_id("claude-work"))
                .is_empty()
        );
        let mut ui = simulator(app_view(&open.plain.state));
        scroll_down(&mut ui);
        ui.click(Id::new("backend-claude-work-remove")).unwrap();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [msg(BackendMessage::Remove(backend_id("claude-work")))]
        );

        backend_send(&mut open, BackendMessage::Remove(backend_id("claude-work")));
        assert!(open.writes().is_empty());
        let names = open
            .plain
            .state
            .app
            .projects_naming(&backend_id("claude-work"))
            .join(", ");
        let question = format!(
            "Projects {names} name this backend in their settings, which will then be invalid. Remove anyway?"
        );
        let mut ui = simulator(app_view(&open.plain.state));
        scroll_down(&mut ui);
        assert!(ui.find(question).is_ok());
        assert!(ui.find("Remove backend").is_err());
        ui.click(Id::new("backend-claude-work-confirm-remove"))
            .unwrap();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [msg(BackendMessage::ConfirmRemove(backend_id(
                "claude-work"
            )))]
        );

        backend_send(
            &mut open,
            BackendMessage::ConfirmRemove(backend_id("claude-work")),
        );
        assert_eq!(
            open.writes(),
            [ConfigEdit::RemoveBackend(backend_id("claude-work"))]
        );
        assert_eq!(open.plain.state.settings_ui.confirming, None);
    }

    #[test]
    fn folding_or_leaving_forgets_the_question() {
        let mut open = naming_work();
        backend_send(&mut open, BackendMessage::Remove(backend_id("claude-work")));
        assert!(open.plain.state.settings_ui.confirming.is_some());
        backend_send(&mut open, BackendMessage::Expand(None));
        assert_eq!(open.plain.state.settings_ui.confirming, None);

        backend_send(&mut open, BackendMessage::Expand(Some(1)));
        backend_send(&mut open, BackendMessage::Remove(backend_id("claude-work")));
        open.send(SettingsMessage::Page(Page::App(Section::General)));
        assert_eq!(open.plain.state.settings_ui.confirming, None);
    }

    #[test]
    fn removing_an_unnamed_backend_writes_at_once() {
        let mut open = on_backends(Some(1));
        backend_send(&mut open, BackendMessage::Remove(backend_id("claude-work")));
        assert_eq!(
            open.writes(),
            [ConfigEdit::RemoveBackend(backend_id("claude-work"))]
        );
        assert_eq!(open.plain.state.settings_ui.expanded, None);
    }

    #[test]
    fn a_rename_of_a_named_backend_says_so_under_the_name() {
        let mut open = naming_work();
        let names = open
            .plain
            .state
            .app
            .projects_naming(&backend_id("claude-work"))
            .join(", ");
        let notice = format!(
            "Projects {names} name this backend in their settings, which will then be invalid."
        );
        let mut ui = simulator(app_view(&open.plain.state));
        assert!(ui.find(notice.clone()).is_err());
        drop(ui);

        backend_send(
            &mut open,
            BackendMessage::Edit(1, BackendPart::Name, "renamed".into()),
        );
        let mut ui = simulator(app_view(&open.plain.state));
        assert!(ui.find(notice).is_ok());
    }

    #[test]
    fn make_default_writes_and_the_default_row_has_no_button() {
        let mut open = on_backends(Some(1));
        let mut ui = simulator(app_view(&open.plain.state));
        scroll_down(&mut ui);
        ui.click(Id::new("backend-claude-work-make-default"))
            .unwrap();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [msg(BackendMessage::MakeDefault(backend_id("claude-work")))]
        );
        backend_send(
            &mut open,
            BackendMessage::MakeDefault(backend_id("claude-work")),
        );
        assert_eq!(
            open.writes(),
            [ConfigEdit::SetDefault(backend_id("claude-work"))]
        );

        let open = on_backends(Some(0));
        let mut ui = simulator(app_view(&open.plain.state));
        assert!(ui.find("Make default").is_err());
        assert!(ui.find("Remove backend").is_ok());
    }

    #[test]
    fn refusing_to_remove_the_default_shows_the_cores_reason() {
        let mut open = on_backends(Some(0));
        backend_send(&mut open, BackendMessage::Remove(backend_id("claude-main")));
        assert!(open.writes().is_empty());
        let mut ui = simulator(app_view(&open.plain.state));
        scroll_down(&mut ui);
        assert!(ui.find("make another backend the default first").is_ok());
    }

    #[test]
    fn a_command_that_was_not_found_marks_its_row() {
        let mut snapshot = file(1);
        snapshot.values.unresolved.insert(backend_id("claude-work"));
        let mut open = opened_with(Ok(snapshot));
        open.send(SettingsMessage::Page(Page::App(Section::Backends)));
        let mut ui = simulator(app_view(&open.plain.state));
        assert!(ui.find("⚠ not found").is_ok());
    }

    #[test]
    fn a_file_without_backends_says_the_built_in_one_is_used() {
        let mut open = opened_with(Ok(valid(1)));
        open.send(SettingsMessage::Page(Page::App(Section::Backends)));
        let mut ui = simulator(app_view(&open.plain.state));
        assert!(
            ui.find(
                "The file defines no backend; the built-in one is used and kept when you add one."
            )
            .is_ok()
        );
        assert!(ui.find("+ Add backend").is_ok());
    }

    #[test]
    fn controls_are_disabled_while_the_file_does_not_let_backends_be_edited() {
        let mut snapshot = file(1);
        snapshot.applied = Err(partitur_core::ConfigProblem {
            at: partitur_core::ProblemAt::Setting("worktree_path"),
            message: "it is broken".into(),
        });
        let mut open = opened_with(Ok(snapshot));
        open.send(SettingsMessage::Page(Page::App(Section::Backends)));
        backend_send(&mut open, BackendMessage::Expand(Some(0)));
        let mut ui = simulator(app_view(&open.plain.state));
        ui.click(Id::new("backend-claude-main-command")).unwrap();
        let _ = ui.typewrite("x");
        scroll_down(&mut ui);
        for id in [
            "backend-add",
            "backend-claude-main-add-arg",
            "backend-claude-main-thinking-omitted",
            "backend-claude-main-remove",
        ] {
            ui.click(Id::new(id)).unwrap();
        }
        assert_eq!(ui.into_messages().count(), 0);
    }
}
