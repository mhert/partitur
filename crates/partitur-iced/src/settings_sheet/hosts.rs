//! The Hosts section of the settings dialog: one row per host of `config.toml`, another computer
//! whose agents, git and files are used from here.
//!
//! A row shows the host's name, its address and whether it is connected, with a *Connect* button
//! while it is not. Why it is not, and what is wrong with the configuration of a connected one,
//! stands below the row. The unfolded row edits the address and the command its files are opened
//! with, which debounce like the fields of General, and pairs the host again with a new code.
//!
//! *Remove* asks once more. A host that projects are on is not removed; its row names them.
//!
//! A new host is a form of its own at the end, one at a time. Its fields are not written: Enter in
//! any of them, or *Pair and add*, pairs with the host, and what was paired is written then. While
//! the pairing runs the form is off and the rest of the dialog answers. *Cancel* drops the form at
//! any time.

use iced::widget::Widget as _;
use iced::widget::{
    Column, Id, Space, button, column, container, row, scrollable, text, text_input,
};
use iced::{Alignment, Element, Length, Padding, Task};
use partitur_core::{
    App, EditTarget, HostDraft, HostId, HostPart, HostState, Pairing, SettingsDialog, TypedCode,
};

use super::{Editing, SettingsMessage, SettingsUi, begin_edit, finish_commit, not_saved, settle};
use crate::app::{Message, State};
use crate::branch_controls::{PICKER_PADDING, field as input_style};
use crate::icon::{self, Icon};
use crate::{style, theme};

/// What the page is about.
const ABOUT: &str = "Other computers whose agents, git and files you use from here.";

/// Where the code of a host comes from.
const CODE_HELP: &str =
    "On that computer run \"partitur serve\", and in a second terminal \"partitur pair\".";

/// A row of the section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKey {
    /// The row of a host of the file.
    Filed(HostId),
    /// The form of the new host.
    New,
}

impl HostKey {
    /// The id of the widget `name` of the row.
    fn id(&self, name: &str) -> Id {
        match self {
            Self::Filed(host) => Id::from(format!("host-{host}-{name}")),
            Self::New => Id::from(format!("host-new-{name}")),
        }
    }
}

/// An interaction with the Hosts section. The code of a host is not shown by `Debug`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostMessage {
    /// The user unfolded the row of this host, or folded the unfolded one for `None`.
    Expand(Option<HostId>),
    /// The user asked for the form of a new host.
    Add,
    /// The user typed into a part of the row.
    Edit(HostKey, HostPart, String),
    /// The typing in the row has rested, or the user pressed Enter in it: the row is committed,
    /// unless it was edited again since the generation this message carries.
    Commit(HostKey, u64),
    /// The user typed the code the host shows.
    Code(HostKey, TypedCode),
    /// The user asked to pair with the host of the row.
    Pair(HostKey),
    /// The user dropped the form of the new host.
    Discard,
    /// The user asked to connect the host.
    Connect(HostId),
    /// The user asked to remove the host.
    Remove(HostId),
    /// The user confirmed removing the host.
    ConfirmRemove(HostId),
}

/// `message` as the dialog's message.
fn msg(message: HostMessage) -> Message {
    Message::Settings(SettingsMessage::Host(message))
}

/// Applies `message`; what was typed into another field or row is committed first.
pub(super) fn update(state: &mut State, message: HostMessage) -> Task<Message> {
    match message {
        HostMessage::Expand(host) => {
            settle(state);
            state.settings_ui.removing = None;
            state.settings_ui.host = host;
        }
        HostMessage::Add => {
            settle(state);
            if position(&state.app, &HostKey::New).is_none() {
                state.app.add_host();
            }
            state.settings_ui.removing = None;
            return iced::widget::operation::focus(HostKey::New.id("name"));
        }
        HostMessage::Edit(key, part, value) => {
            let Some(index) = position(&state.app, &key) else {
                return Task::none();
            };
            return begin_edit(
                state,
                &Editing::Host(key.clone()),
                |app| app.edit_host(index, part, value),
                |generation| SettingsMessage::Host(HostMessage::Commit(key, generation)),
            );
        }
        HostMessage::Commit(key, generation) => {
            finish_commit(state, generation, Some(Editing::Host(key)));
        }
        HostMessage::Code(key, code) => {
            if let Some(index) = position(&state.app, &key) {
                state.app.type_host_code(index, code);
            }
        }
        HostMessage::Pair(key) => {
            settle(state);
            if let Some(index) = position(&state.app, &key) {
                state.app.pair_host(index);
            }
        }
        HostMessage::Discard => {
            settle(state);
            if let Some(index) = position(&state.app, &HostKey::New) {
                state.app.discard_host(index);
            }
        }
        HostMessage::Connect(host) => {
            settle(state);
            state.app.connect_host(&host);
        }
        HostMessage::Remove(host) => {
            settle(state);
            if state.app.projects_on(&host).is_empty() {
                state.settings_ui.removing = Some(host);
            } else {
                // The core refuses it, and the row says which projects keep the host.
                state.app.remove_host(&host);
            }
        }
        HostMessage::ConfirmRemove(host) => {
            settle(state);
            state.settings_ui.removing = None;
            state.app.remove_host(&host);
        }
    }
    Task::none()
}

/// The position of the row `key` names, if it is still there.
fn position(app: &App, key: &HostKey) -> Option<usize> {
    let mut rows = app.settings()?.host_drafts().iter();
    rows.position(|row| match key {
        HostKey::Filed(host) => row.original() == Some(host),
        HostKey::New => row.original().is_none(),
    })
}

/// Commits the row `key` names; one that is gone is not committed.
pub(super) fn commit(app: &mut App, key: &HostKey) {
    if let Some(index) = position(app, key) {
        app.commit_host(index);
    }
}

/// Whether a row of `dialog` says that something is wrong with it.
pub(super) fn failing(dialog: &SettingsDialog) -> bool {
    let mut rows = dialog.host_drafts().iter();
    rows.any(|row| row.error.is_some() || matches!(row.pairing, Pairing::Failed(_)))
}

/// The section: a row per host, the unfolded one editable, then the form of a new host or the
/// button that opens it.
pub(super) fn view<'a>(
    dialog: &'a SettingsDialog,
    app: &App,
    ui: &SettingsUi,
) -> Element<'a, Message> {
    let editable = dialog.editable(EditTarget::Hosts);
    let hosts = app.hosts();
    let mut rows = column![text(ABOUT).size(theme::SMALL).style(style::muted)].spacing(4);
    let mut adding = false;
    for draft in dialog.host_drafts() {
        let Some(host) = draft.original() else {
            adding = true;
            rows = rows.push(form(draft, editable));
            continue;
        };
        let open = ui.host.as_ref() == Some(host);
        let state = hosts.iter().find(|view| view.host == *host);
        let state = state.map(|view| &view.state);
        rows = rows.push(header(draft, host, state, open));
        if let Some(note) = state.and_then(|state| state_note(host, state)) {
            rows = rows.push(
                container(note)
                    .padding(Padding::ZERO.left(26).right(10))
                    .boxed(),
            );
        }
        if open {
            rows = rows.push(editor(draft, host, ui, editable));
        }
    }
    let mut page = column![
        scrollable(container(rows).padding([0, 12]))
            .smooth_scroll(false)
            .width(Length::Fill)
            .height(Length::Fill)
    ]
    .spacing(8);
    if !adding {
        page = page.push(small_button(
            "+ Add a host",
            Id::from("host-add"),
            editable.then_some(msg(HostMessage::Add)),
        ));
    }
    page.boxed()
}

/// The row of `host`: the fold mark, its name, its address and its `state`, and the button that
/// connects it while it is not.
fn header<'a>(
    draft: &HostDraft,
    host: &HostId,
    state: Option<&HostState>,
    open: bool,
) -> Element<'a, Message> {
    let mark = if open {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    let mut line = row![
        icon::icon(mark, |tokens| tokens.muted),
        text(host.to_string())
            .size(theme::SMALL)
            .font(theme::UI_SEMIBOLD),
        text(draft.address.clone())
            .size(theme::SMALL)
            .font(theme::MONO)
            .style(style::muted),
        Space::new().width(Length::Fill),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    let label = state.map(|state| match state {
        HostState::NotConnected { .. } | HostState::NotSetUp => {
            text("not connected").style(style::muted)
        }
        HostState::Connecting => text("connecting…").style(style::muted),
        HostState::Connected { .. } => text("connected").style(style::ink(|tokens| tokens.done.fg)),
    });
    if let Some(label) = label {
        line = line.push(label.size(theme::SMALL).boxed());
    }
    let target = (!open).then(|| host.clone());
    let fold = container(
        button(line)
            .width(Length::Fill)
            .padding([6, 10])
            .style(if open {
                style::selected_row_button
            } else {
                style::row_button
            })
            .on_press(msg(HostMessage::Expand(target))),
    )
    .id(Id::from(format!("host-{host}")))
    .width(Length::Fill);
    let mut line = row![fold].spacing(8).align_y(Alignment::Center);
    if let Some(HostState::NotConnected { .. }) = state {
        line = line.push(small_button(
            "Connect",
            HostKey::Filed(host.clone()).id("connect"),
            Some(msg(HostMessage::Connect(host.clone()))),
        ));
    }
    line.boxed()
}

/// What there is to say of the `state` of `host` below its row.
fn state_note<'a>(host: &HostId, state: &HostState) -> Option<Element<'a, Message>> {
    match state {
        HostState::NotConnected { reason } => {
            let reason = reason.clone()?;
            Some(text(reason).size(theme::SMALL).style(style::muted).boxed())
        }
        HostState::Connecting | HostState::NotSetUp => None,
        HostState::Connected { config_error } => {
            let error = config_error.as_ref()?;
            Some(notice(format!(
                "the configuration of {host} cannot be used, so its built-in agent runs: {error}"
            )))
        }
    }
}

/// What the fields of a row need to draw themselves.
struct Fields {
    /// The row.
    key: HostKey,
    /// Whether they can be typed into now.
    enabled: bool,
    /// What Enter in a field that is not the code's sends.
    submit: HostMessage,
}

impl Fields {
    /// The field `name`, headed by `label`, that shows `value` and edits `part` of the row.
    fn input<'a>(
        &self,
        label: &'static str,
        placeholder: &'static str,
        value: &'a str,
        (name, part): (&str, HostPart),
    ) -> Element<'a, Message> {
        let key = self.key.clone();
        let edit = move |value| msg(HostMessage::Edit(key.clone(), part, value));
        let submit = self.submit.clone();
        self.field(label, placeholder, value, name, edit, submit)
    }

    /// The field of the code that the host shows.
    fn code<'a>(&self, draft: &'a HostDraft) -> Element<'a, Message> {
        let key = self.key.clone();
        let edit = move |typed: String| msg(HostMessage::Code(key.clone(), TypedCode::new(typed)));
        let submit = HostMessage::Pair(self.key.clone());
        column![
            self.field(
                "Pairing code",
                "",
                draft.code.as_str(),
                "code",
                edit,
                submit
            ),
            text(CODE_HELP).size(theme::SMALL).style(style::muted),
        ]
        .spacing(4)
        .boxed()
    }

    /// The field `name`, headed by `label`, whose typing sends what `edit` makes of it and whose
    /// Enter sends `submit`.
    fn field<'a>(
        &self,
        label: &'static str,
        placeholder: &'static str,
        value: &'a str,
        name: &str,
        edit: impl Fn(String) -> Message + 'a,
        submit: HostMessage,
    ) -> Element<'a, Message> {
        let input = text_input(placeholder, value)
            .id(self.key.id(name))
            .on_input_maybe(self.enabled.then_some(edit))
            .on_submit_maybe(self.enabled.then(|| msg(submit)))
            .width(Length::Fill)
            .padding(PICKER_PADDING)
            .size(theme::SMALL)
            .font(theme::MONO)
            .style(input_style);
        let label = text(label).size(theme::SMALL).font(theme::UI_SEMIBOLD);
        column![label, input].spacing(4).boxed()
    }

    /// The field of the command the files of the host are opened with.
    fn file_opener<'a>(&self, draft: &'a HostDraft) -> Element<'a, Message> {
        self.input(
            "File opener",
            "none, so its files are not opened here",
            &draft.file_opener,
            ("file-opener", HostPart::FileOpener),
        )
    }

    /// The field of where the host is reached.
    fn address<'a>(&self, draft: &'a HostDraft) -> Element<'a, Message> {
        self.input(
            "Address",
            "host or 10.0.0.7:7411",
            &draft.address,
            ("address", HostPart::Address),
        )
    }
}

/// The unfolded row of `host`: its address, its file opener, the code that pairs it again, and the
/// button that removes it or the question that asks to confirm that.
fn editor<'a>(
    draft: &'a HostDraft,
    host: &HostId,
    ui: &SettingsUi,
    editable: bool,
) -> Element<'a, Message> {
    let key = HostKey::Filed(host.clone());
    let enabled = editable && !draft.running();
    let fields = Fields {
        key: key.clone(),
        enabled,
        submit: HostMessage::Commit(key.clone(), ui.generation),
    };
    let pair = small_button(
        if draft.running() {
            "Pairing…"
        } else {
            "Pair again"
        },
        key.id("pair"),
        enabled.then(|| msg(HostMessage::Pair(key.clone()))),
    );
    let mut body = column![
        fields.address(draft),
        fields.file_opener(draft),
        fields.code(draft)
    ]
    .spacing(10);
    if ui.removing.as_ref() == Some(host) {
        let confirm = msg(HostMessage::ConfirmRemove(host.clone()));
        body = body
            .push(pair)
            .push(notice(format!(
                "Remove {host}? This computer forgets the pairing, so adding it again takes a new code."
            )))
            .push(danger_button(
                "Remove host",
                key.id("confirm-remove"),
                enabled.then_some(confirm),
            ));
    } else {
        let remove = msg(HostMessage::Remove(host.clone()));
        body = body.push(
            row![
                pair,
                Space::new().width(Length::Fill),
                danger_button("Remove", key.id("remove"), enabled.then_some(remove)),
            ]
            .boxed(),
        );
    }
    indented(with_errors(body, draft))
}

/// The form of a new host: its name, its address and the code it shows. One that is paired and only
/// could not be saved is saved again without a code.
fn form(draft: &HostDraft, editable: bool) -> Element<'_, Message> {
    let key = HostKey::New;
    let enabled = editable && !draft.running();
    let paired = draft.pairing == Pairing::Done;
    let fields = Fields {
        key: key.clone(),
        enabled,
        submit: HostMessage::Pair(key.clone()),
    };
    let last = if paired {
        let saved = text("It is paired and only has to be saved.").size(theme::SMALL);
        saved.style(style::muted).boxed()
    } else {
        fields.code(draft)
    };
    let label = match draft.pairing {
        Pairing::Running => "Pairing…",
        Pairing::Done => "Add",
        Pairing::None | Pairing::Failed(_) => "Pair and add",
    };
    let actions = row![
        Space::new().width(Length::Fill),
        small_button("Cancel", key.id("cancel"), Some(msg(HostMessage::Discard))),
        container(
            button(text(label).size(theme::SMALL))
                .padding([2, 10])
                .style(style::primary_button)
                .on_press_maybe(enabled.then(|| msg(HostMessage::Pair(key.clone())))),
        )
        .id(key.id("pair")),
    ]
    .spacing(8);
    let body = column![
        text("New host").size(theme::SMALL).font(theme::UI_SEMIBOLD),
        fields.input("Name", "host", &draft.name, ("name", HostPart::Name)),
        fields.address(draft),
        last,
        actions,
    ]
    .spacing(10);
    // Set apart from the row above it, whose reason it would seem to go on with.
    container(with_errors(body, draft))
        .padding(Padding::new(10.0).top(16))
        .boxed()
}

/// `body` with what is wrong with `draft` below it.
fn with_errors<'a>(
    body: Column<Element<'a, Message>>,
    draft: &HostDraft,
) -> Column<Element<'a, Message>> {
    let error = draft.error.as_ref().map(|error| {
        // A row that says what the file says was refused something else than its text, and a form
        // that is not paired has nothing to save yet.
        if draft.changed() && (draft.original().is_some() || draft.pairing == Pairing::Done) {
            not_saved(error)
        } else {
            error.clone()
        }
    });
    let failed = match &draft.pairing {
        Pairing::Failed(reason) => Some(format!("not paired: {reason}")),
        Pairing::None | Pairing::Running | Pairing::Done => None,
    };
    [error, failed]
        .into_iter()
        .flatten()
        .fold(body, |body, reason| {
            body.push(
                text(reason)
                    .size(theme::SMALL)
                    .style(style::ink(|tokens| tokens.failed.fg))
                    .boxed(),
            )
        })
}

/// `body` set in below its row.
fn indented(body: Column<Element<'_, Message>>) -> Element<'_, Message> {
    container(body)
        .padding(Padding {
            top: 4.0,
            right: 10.0,
            bottom: 10.0,
            left: 26.0,
        })
        .boxed()
}

/// A note in the colour of what waits for the user.
fn notice<'a>(note: String) -> Element<'a, Message> {
    text(note)
        .size(theme::SMALL)
        .style(style::ink(|tokens| tokens.asks_you.fg))
        .boxed()
}

/// The small button `label`, found by `id`.
fn small_button<'a>(
    label: &'static str,
    id: Id,
    on_press: Option<Message>,
) -> Element<'a, Message> {
    container(
        button(text(label).size(theme::SMALL))
            .padding([2, 10])
            .style(style::outlined_button)
            .on_press_maybe(on_press),
    )
    .id(id)
    .boxed()
}

/// The small button `label` of what cannot be taken back, found by `id`.
fn danger_button<'a>(
    label: &'static str,
    id: Id,
    on_press: Option<Message>,
) -> Element<'a, Message> {
    container(
        button(text(label).size(theme::SMALL))
            .padding([2, 10])
            .style(style::danger_button)
            .on_press_maybe(on_press),
    )
    .id(id)
    .boxed()
}

#[cfg(test)]
mod tests;
