//! The settings dialog: a sheet over the window with the sections of `config.toml` the user
//! can change, opened with the gear at the toolbar's left end or Ctrl+, (⌘, on macOS).
//!
//! The title row names the dialog and the file it edits, in the mono font, with a ✕ that
//! closes it. Below it a sidebar lists the sections, General, Backends and Notifications,
//! and the selected one shows to its right; a section whose controls hold an invalid draft,
//! or that the file's problem lies in, carries a red dot. The footer says that changes apply
//! as they are made and running sessions keep theirs, and how many changes are not saved.
//!
//! General shows the worktree path, the link opener and the file opener as text fields and the check for
//! updates as a switch. A text field keeps what was typed as a draft and is committed once
//! its typing has rested for [`COMMIT_AFTER`], or at once on Enter; a draft that is invalid
//! or was refused shows its reason in red with `not saved`. A file that changed outside
//! Partitur, a file that cannot be read and a file that does not apply each show a banner
//! with the reason and a `Reload` button. Controls the core does not let be edited now are
//! drawn disabled.
//!
//! Backends lists the backends of the file as rows, see [`backends`]; its text parts debounce
//! like the text fields of General and commit the whole backend.
//!
//! Notifications lists the events as a grid of checkboxes for sessions and for their children,
//! see [`notifications`]; a click writes the list at once.
//!
//! Escape, the ✕ and a click on the backdrop close the dialog and drop its drafts; the core
//! owns everything else (see [`partitur_core::App::open_settings`]).

use std::thread;
use std::time::Duration;

use iced::widget::{Id, Space, button, column, container, row, text, text_input, toggler};
use iced::{Alignment, Border, Element, Length, Padding, Task, Theme};
use partitur_core::{
    App, BackendId, EditTarget, NotifyEvent, ProblemAt, SettingField, SettingsDialog,
};

use crate::app::{BareKey, Message, State};
use crate::background::off_loop;
use crate::branch_controls::{PICKER_PADDING, field as input_style};
use crate::icon::{self, Icon};
use crate::sheet::{self, GAP, PADDING, TITLE_SIZE, sheet_style};
use crate::theme::Tokens;
use crate::{home_path, style, theme};

mod backends;
mod notifications;

pub use backends::BackendMessage;
use backends::{RowKey, resolve};

/// The width of the dialog, in logical pixels.
pub(crate) const WIDTH: f32 = 760.0;

/// How long typing in a text field rests before its draft is committed.
pub(crate) const COMMIT_AFTER: Duration = Duration::from_millis(500);

/// The width of the sidebar.
const SIDEBAR: f32 = 170.0;

/// The height of the pane the sections show in, which keeps the dialog's size from following
/// the section.
const PANE_HEIGHT: f32 = 330.0;

/// The diameter of the red dot on a section that holds a problem.
const DOT: f32 = 6.0;

/// A section of the dialog.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Section {
    /// The worktree path, the link opener, the file opener and the check for updates.
    #[default]
    General,
    /// The backends sessions can start with.
    Backends,
    /// The events that raise a desktop notice.
    Notifications,
}

impl Section {
    /// The sections in the order the sidebar lists them.
    const ALL: [Self; 3] = [Self::General, Self::Backends, Self::Notifications];

    /// The name the sidebar shows.
    fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Backends => "Backends",
            Self::Notifications => "Notifications",
        }
    }
}

/// An interaction with the settings dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsMessage {
    /// The user asked to open the dialog.
    Open,
    /// The user closed the dialog.
    Close,
    /// The user picked a section in the sidebar.
    Section(Section),
    /// The user typed into the text field of the setting; the draft is now the text.
    Edit(SettingField, String),
    /// The typing in the field has rested, or the user pressed Enter in it: the draft is
    /// committed, unless it was edited again since the generation this message carries.
    Commit(SettingField, u64),
    /// The user flipped the switch of the check for updates.
    ToggleUpdateCheck,
    /// The user flipped the checkbox of a notified event.
    Notify(NotifyEvent),
    /// The user asked to read the file again.
    Reload,
    /// The user did something in the Backends section.
    Backend(BackendMessage),
}

/// What the dialog remembers besides the core's drafts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SettingsUi {
    /// The section shown.
    pub section: Section,
    /// The backend row that is unfolded, if any, by the backend it edits and not by its
    /// position, which a write or a reload can change.
    pub expanded: Option<RowKey>,
    /// How often a text field was edited or committed; a commit is made for the count at the
    /// time it was scheduled and is ignored once the count moved on.
    pub generation: u64,
    /// The backend whose removal waits for the user's confirmation, because projects name it.
    pub confirming: Option<BackendId>,
    /// The text field or backend row edited last, which is committed at once when another
    /// one is edited.
    editing: Option<Editing>,
}

/// What the user typed into last.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Editing {
    /// A text field of General.
    Field(SettingField),
    /// The backend row this key finds.
    Backend(RowKey),
}

/// Applies `message`: opening reads the file afresh, closing drops the drafts, and an edit
/// stores the draft and schedules its commit after [`COMMIT_AFTER`].
pub(crate) fn update(state: &mut State, message: SettingsMessage) -> Task<Message> {
    match message {
        SettingsMessage::Open => {
            state.app.open_settings();
            // The generation goes on counting, so a commit scheduled before the dialog was
            // closed never matches an edit of this opening.
            state.settings_ui = SettingsUi {
                generation: state.settings_ui.generation,
                ..SettingsUi::default()
            };
        }
        SettingsMessage::Close => {
            settle(state);
            state.app.close_settings();
        }
        SettingsMessage::Section(section) => {
            settle(state);
            state.settings_ui.confirming = None;
            state.settings_ui.section = section;
        }
        SettingsMessage::Edit(field, value) => {
            return begin_edit(
                state,
                &Editing::Field(field),
                |app| app.edit_setting(field, value),
                |generation| SettingsMessage::Commit(field, generation),
            );
        }
        SettingsMessage::Commit(field, generation) => {
            finish_commit(state, generation, Some(Editing::Field(field)));
        }
        SettingsMessage::ToggleUpdateCheck => {
            settle(state);
            state.app.toggle_update_check();
        }
        SettingsMessage::Notify(event) => {
            settle(state);
            state.app.toggle_notify(event);
        }
        SettingsMessage::Reload => {
            settle(state);
            state.app.reload_settings();
        }
        SettingsMessage::Backend(message) => return backends::update(state, message),
    }
    Task::none()
}

/// Commits the field edited last, if its commit is still waiting: the user left it for
/// something else. Its scheduled commit is stale from now on.
fn settle(state: &mut State) {
    let ui = &mut state.settings_ui;
    if let Some(editing) = ui.editing.take() {
        commit_pending(&mut state.app, editing);
        ui.generation = ui.generation.saturating_add(1);
    }
}

/// Commits what `editing` names; a backend row that is gone is not committed.
fn commit_pending(app: &mut App, editing: Editing) {
    match editing {
        Editing::Field(field) => app.commit_setting(field),
        Editing::Backend(key) => {
            if let Some(index) = app.settings().and_then(|dialog| resolve(dialog, &key)) {
                app.commit_backend(index);
            }
        }
    }
}

/// Whether `a` and `b` name the same field or the same backend row.
fn same_target(app: &App, a: &Editing, b: &Editing) -> bool {
    match (a, b) {
        (Editing::Field(a), Editing::Field(b)) => a == b,
        (Editing::Backend(a), Editing::Backend(b)) => {
            let row = |key| app.settings().and_then(|dialog| resolve(dialog, key));
            row(a).is_some() && row(a) == row(b)
        }
        _ => false,
    }
}

/// Starts or goes on with an edit of `editing`, the one rule of every text control of the
/// dialog: what was edited before is committed at once, since its scheduled commit is stale
/// from now on; `apply` stores the draft; and the commit `commit` makes for the new
/// generation is scheduled after [`COMMIT_AFTER`].
fn begin_edit(
    state: &mut State,
    editing: &Editing,
    apply: impl FnOnce(&mut App),
    commit: impl FnOnce(u64) -> SettingsMessage,
) -> Task<Message> {
    let ui = &mut state.settings_ui;
    let before = ui.editing.replace(editing.clone());
    if let Some(before) = before.filter(|before| !same_target(&state.app, before, editing)) {
        commit_pending(&mut state.app, before);
    }
    apply(&mut state.app);
    ui.generation = ui.generation.saturating_add(1);
    commit_later(commit(ui.generation))
}

/// Takes up a commit made for `generation`, unless the typing was edited again since. What
/// was edited last is committed; `fallback` is what it is when nothing waits, as when Enter
/// was pressed after the commit. The commit scheduled for the same typing finds the
/// generation spent.
fn finish_commit(state: &mut State, generation: u64, fallback: Option<Editing>) {
    let ui = &mut state.settings_ui;
    if generation == ui.generation {
        if let Some(editing) = ui.editing.take().or(fallback) {
            commit_pending(&mut state.app, editing);
        }
        ui.generation = ui.generation.saturating_add(1);
    }
}

/// The task that sends `commit`, a commit for the generation it carries, after
/// [`COMMIT_AFTER`], on a thread of its own so the window never waits.
fn commit_later(commit: SettingsMessage) -> Task<Message> {
    Task::future(async move {
        // A thread that could not start commits at once, which only commits early.
        let _ = off_loop("settings-commit", || thread::sleep(COMMIT_AFTER)).await;
        Message::Settings(commit)
    })
}

/// What the bare `key` does while the dialog is open: Escape closes it, every other key does
/// nothing, since the window under the dialog takes no keys.
pub(crate) fn press(state: &mut State, key: BareKey) -> Task<Message> {
    match key {
        BareKey::Escape => update(state, SettingsMessage::Close),
        BareKey::Tab
        | BareKey::BackTab
        | BareKey::ArrowDown
        | BareKey::ArrowUp
        | BareKey::Enter
        | BareKey::N
        | BareKey::A
        | BareKey::D
        | BareKey::G
        | BareKey::F2
        | BareKey::Digit(_) => Task::none(),
    }
}

/// Whether `section` holds an invalid draft or the file's problem, which the sidebar marks
/// with a red dot.
pub(crate) fn flagged(dialog: &SettingsDialog, section: Section) -> bool {
    let problem = dialog.problem().map(|problem| problem.at);
    match section {
        Section::General => {
            let drafts = [
                SettingField::WorktreePath,
                SettingField::LinkOpener,
                SettingField::FileOpener,
            ]
            .into_iter()
            .any(|field| {
                dialog
                    .draft(field)
                    .is_some_and(|draft| draft.error.is_some())
            });
            drafts
                || dialog.failure().is_some()
                || matches!(
                    problem,
                    Some(
                        ProblemAt::File
                            | ProblemAt::Setting("worktree_path" | "link_opener" | "file_opener")
                    )
                )
        }
        Section::Backends => {
            dialog.file_error().is_some()
                || problem == Some(ProblemAt::Backends)
                || dialog
                    .backend_drafts()
                    .iter()
                    .any(|row| row.error.is_some())
        }
        Section::Notifications => problem == Some(ProblemAt::Setting("notify")),
    }
}

/// `error` as a field shows it: the reason, then `not saved` unless it says so already.
fn not_saved(error: &str) -> String {
    if error.ends_with("not saved") {
        error.to_owned()
    } else {
        format!("{error} — not saved")
    }
}

/// The footer's count of changes that are not saved, `None` for none.
fn unsaved_label(count: usize) -> Option<String> {
    match count {
        0 => None,
        1 => Some("1 change not saved".to_owned()),
        count => Some(format!("{count} changes not saved")),
    }
}

/// `page` with the dialog over it while the core shows one. The backdrop takes every click
/// meant for the page; a click on it closes the dialog.
pub(crate) fn view<'a>(
    page: Element<'a, Message>,
    app: &'a App,
    ui: &'a SettingsUi,
    tokens: &Tokens,
) -> Element<'a, Message> {
    let Some(dialog) = app.settings() else {
        return page;
    };
    let mut content = column![title(dialog)].spacing(GAP);
    for banner in banners(dialog, tokens) {
        content = content.push(banner);
    }
    let shown: Element<'a, Message> = match ui.section {
        Section::General => general(dialog, ui, tokens),
        Section::Backends => backends::view(dialog, app, ui, tokens),
        Section::Notifications => notifications::view(dialog),
    };
    content = content
        .push(
            row![
                sidebar(dialog, ui.section, tokens),
                container(shown).width(Length::Fill).height(PANE_HEIGHT)
            ]
            .spacing(GAP),
        )
        .push(footer(dialog));
    let card = container(content)
        .width(WIDTH)
        .padding(PADDING)
        .style(sheet_style)
        .into();
    sheet::modal(
        page,
        card,
        Alignment::Center,
        Padding::ZERO,
        Message::Settings(SettingsMessage::Close),
    )
}

/// The title row: the dialog's name, the file's path in the mono font and the ✕.
fn title(dialog: &SettingsDialog) -> Element<'_, Message> {
    let home = std::env::home_dir();
    let path = dialog
        .path()
        .map(|path| home_path::abbreviated(path, home.as_deref()))
        .unwrap_or_default();
    let close = button(icon::centered(Icon::Close, |theme, status| {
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
    .on_press(Message::Settings(SettingsMessage::Close));
    row![
        text("Settings").size(TITLE_SIZE).font(theme::UI_SEMIBOLD),
        text(path)
            .size(theme::SMALL)
            .font(theme::MONO)
            .style(style::muted),
        Space::new().width(Length::Fill),
        container(close).id(Id::new("settings-close")),
    ]
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
}

/// The banners above the sections: the file changed outside Partitur, the file cannot be
/// read, the file does not apply and the last toggle was not saved.
fn banners<'a>(dialog: &'a SettingsDialog, tokens: &Tokens) -> Vec<Element<'a, Message>> {
    let mut banners = Vec::new();
    if dialog.conflict() {
        banners.push(banner(
            "config.toml changed outside Partitur".to_owned(),
            true,
            tokens,
        ));
    }
    if let Some(error) = dialog.file_error() {
        banners.push(banner(error.to_string(), true, tokens));
    }
    if let Some(problem) = dialog.problem() {
        banners.push(banner(problem.message.clone(), true, tokens));
    }
    if let Some(failure) = dialog.failure() {
        banners.push(banner(failure.to_owned(), false, tokens));
    }
    banners
}

/// A banner in the colour of failures that says `message`, with a `Reload` button when
/// `reload` holds.
fn banner<'a>(message: String, reload: bool, tokens: &Tokens) -> Element<'a, Message> {
    let tint = tokens.failed;
    let mut line = row![
        text(message)
            .size(theme::SMALL)
            .style(style::ink(|tokens| tokens.failed.fg))
            .width(Length::Fill)
    ]
    .spacing(12)
    .align_y(Alignment::Center);
    if reload {
        line = line.push(
            button(text("Reload").size(theme::SMALL))
                .padding([2, 10])
                .style(style::outlined_button)
                .on_press(Message::Settings(SettingsMessage::Reload)),
        );
    }
    container(line)
        .padding([6, 12])
        .width(Length::Fill)
        .style(move |_: &Theme| container::Style {
            background: Some(tint.bg.into()),
            border: Border::default().rounded(style::ROW_RADIUS),
            ..container::Style::default()
        })
        .into()
}

/// The sidebar: one button per section, the selected one marked, with a red dot on those
/// that [`flagged`] names.
fn sidebar<'a>(
    dialog: &SettingsDialog,
    selected: Section,
    tokens: &Tokens,
) -> Element<'a, Message> {
    let red = tokens.failed.fg;
    let entries = Section::ALL.into_iter().map(|section| {
        let mut label = row![
            text(section.label()).size(theme::SMALL),
            Space::new().width(Length::Fill)
        ]
        .align_y(Alignment::Center);
        if flagged(dialog, section) {
            label = label.push(container(Space::new()).width(DOT).height(DOT).style(
                move |_: &Theme| container::Style {
                    background: Some(red.into()),
                    border: Border::default().rounded(DOT / 2.0),
                    ..container::Style::default()
                },
            ));
        }
        button(label)
            .width(Length::Fill)
            .padding([6, 10])
            .style(if section == selected {
                style::selected_row_button
            } else {
                style::row_button
            })
            .on_press(Message::Settings(SettingsMessage::Section(section)))
            .into()
    });
    column(entries).spacing(2).width(SIDEBAR).into()
}

/// The General section: the two text settings and the check for updates.
fn general<'a>(
    dialog: &'a SettingsDialog,
    ui: &SettingsUi,
    tokens: &Tokens,
) -> Element<'a, Message> {
    let updates_editable = dialog.editable(EditTarget::UpdateCheck);
    let updates = toggler(dialog.update_check())
        .label("Check for updates")
        .size(14)
        .spacing(8)
        .text_size(theme::SMALL)
        .style(style::switch)
        .on_toggle_maybe(
            updates_editable.then_some(|_| Message::Settings(SettingsMessage::ToggleUpdateCheck)),
        );
    column![
        text_setting(
            dialog,
            SettingField::WorktreePath,
            "Worktree path",
            "Where a new worktree goes; {repo_path}, {repo}, {project} and {branch} stand for what they name.",
            "{repo_path}/../{repo}-wt/{branch}",
            ui.generation,
            tokens,
        ),
        text_setting(
            dialog,
            SettingField::LinkOpener,
            "Open links with",
            "The command a clicked link is added to; empty uses the system's handler.",
            "the system's default handler",
            ui.generation,
            tokens,
        ),
        text_setting(
            dialog,
            SettingField::FileOpener,
            "Open files and folders with",
            "The command a clicked file or folder opens with; {path} and {line} stand for the file and its line (1 if none), and without them the path is appended. Empty uses the system's handler.",
            "the system's default handler",
            ui.generation,
            tokens,
        ),
        container(updates).id(Id::new("settings-update-check")),
    ]
    .spacing(GAP)
    .into()
}

/// The control of the text setting `field`: its `label` and `help`, then the field with the
/// draft or what the file holds, and below it the draft's error. The field is disabled
/// unless the core lets it be edited; Enter commits at once, for `generation`.
fn text_setting<'a>(
    dialog: &'a SettingsDialog,
    field: SettingField,
    label: &'static str,
    help: &'static str,
    placeholder: &'static str,
    generation: u64,
    tokens: &Tokens,
) -> Element<'a, Message> {
    let draft = dialog.draft(field);
    let filed = dialog.values().and_then(|values| match field {
        SettingField::WorktreePath => values.worktree_path.as_deref(),
        SettingField::LinkOpener => values.link_opener.as_deref(),
        SettingField::FileOpener => values.file_opener.as_deref(),
    });
    let value = draft.map_or_else(|| filed.unwrap_or_default(), |draft| draft.value.as_str());
    let error = draft.and_then(|draft| draft.error.as_deref());
    let editable = dialog.editable(EditTarget::Setting(field.key()));
    let red = tokens.failed.fg;
    let input = text_input(placeholder, value)
        .id(Id::new(field.key()))
        .on_input_maybe(
            editable.then_some(move |value| Message::Settings(SettingsMessage::Edit(field, value))),
        )
        .on_submit_maybe(
            editable.then_some(Message::Settings(SettingsMessage::Commit(
                field, generation,
            ))),
        )
        .width(Length::Fill)
        .padding(PICKER_PADDING)
        .size(theme::SMALL)
        .font(theme::MONO)
        .style(move |theme: &Theme, status| {
            let mut look = input_style(theme, status);
            if error.is_some() {
                look.border.color = red;
            }
            look
        });
    let mut setting = column![
        text(label).size(theme::SMALL).font(theme::UI_SEMIBOLD),
        text(help).size(theme::SMALL).style(style::muted),
        input
    ]
    .spacing(4);
    if let Some(error) = error {
        setting = setting.push(
            text(not_saved(error))
                .size(theme::SMALL)
                .style(style::ink(|tokens| tokens.failed.fg)),
        );
    }
    setting.into()
}

/// The footer: what applies as the user goes on the left, how many changes are not saved on
/// the right.
fn footer<'a>(dialog: &SettingsDialog) -> Element<'a, Message> {
    let mut line = row![
        text("Changes apply as you make them · running sessions keep theirs")
            .size(theme::SMALL)
            .style(style::dim),
        Space::new().width(Length::Fill)
    ]
    .align_y(Alignment::Center);
    if let Some(unsaved) = unsaved_label(dialog.unsaved()) {
        line = line.push(
            text(unsaved)
                .size(theme::SMALL)
                .style(style::ink(|tokens| tokens.asks_you.fg)),
        );
    }
    line.into()
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use std::path::PathBuf;

    use iced_test::simulator;
    use partitur_core::testing::{ConfigCall, ScriptedConfigFile};
    use partitur_core::{
        AppliedConfig, ConfigEdit, ConfigEvent, ConfigFileError, ConfigProblem, ConfigSnapshot,
        ConfigValues, Fingerprint, ProblemAt, SettingsLayer, WriteRefusal,
    };

    use super::*;
    use crate::app::{update as app_update, view as app_view};
    use crate::test_support::{Plain, plain, two_backends};

    /// A session's state with a config port that records its calls, the dialog opened.
    pub(super) struct Opened {
        pub(super) plain: Plain,
        pub(super) port: ScriptedConfigFile,
    }

    fn values() -> ConfigValues {
        ConfigValues {
            worktree_path: None,
            link_opener: None,
            file_opener: None,
            notify: None,
            update_check: true,
            default: None,
            backends: Vec::new(),
            unresolved: std::collections::BTreeSet::new(),
        }
    }

    /// A read of a file that applies.
    pub(super) fn valid(fingerprint: u64) -> ConfigSnapshot {
        let (backends, default) = two_backends();
        ConfigSnapshot {
            path: PathBuf::from("/home/me/.config/partitur/config.toml"),
            fingerprint: Fingerprint(fingerprint),
            values: values(),
            applied: Ok(AppliedConfig {
                global: SettingsLayer::default(),
                backends,
                default,
                update_check: true,
            }),
        }
    }

    /// A read of a file that does not apply, for a problem at `at`.
    fn broken(at: ProblemAt) -> ConfigSnapshot {
        ConfigSnapshot {
            applied: Err(ConfigProblem {
                at,
                message: "it is broken".into(),
            }),
            ..valid(1)
        }
    }

    fn send(state: &mut State, message: SettingsMessage) {
        let _task = app_update(state, Message::Settings(message));
    }

    pub(super) fn opened_with(outcome: Result<ConfigSnapshot, ConfigFileError>) -> Opened {
        let mut plain = plain();
        let port = ScriptedConfigFile::new();
        plain.state.app.set_config_file(Box::new(port.clone()));
        send(&mut plain.state, SettingsMessage::Open);
        let request = match port.calls().last() {
            Some(ConfigCall::Read(request)) => *request,
            other => panic!("expected a read, got {other:?}"),
        };
        let _task = app_update(
            &mut plain.state,
            Message::Config(Box::new(ConfigEvent::Read { request, outcome })),
        );
        Opened { plain, port }
    }

    fn opened() -> Opened {
        opened_with(Ok(valid(1)))
    }

    impl Opened {
        pub(super) fn send(&mut self, message: SettingsMessage) {
            send(&mut self.plain.state, message);
        }

        pub(super) fn writes(&self) -> Vec<ConfigEdit> {
            self.port
                .calls()
                .into_iter()
                .filter_map(|call| match call {
                    ConfigCall::Write(_, edit, _) => Some(edit),
                    _ => None,
                })
                .collect()
        }

        pub(super) fn dialog(&self) -> &SettingsDialog {
            self.plain.state.app.settings().unwrap()
        }
    }

    fn worktree() -> SettingField {
        SettingField::WorktreePath
    }

    #[test]
    fn a_stale_commit_is_ignored() {
        let mut open = opened();
        open.send(SettingsMessage::Edit(worktree(), "../a/{branch}".into()));
        open.send(SettingsMessage::Edit(
            worktree(),
            "../trees/{branch}".into(),
        ));
        assert_eq!(open.plain.state.settings_ui.generation, 2);

        open.send(SettingsMessage::Commit(worktree(), 1));
        assert_eq!(open.writes(), []);

        open.send(SettingsMessage::Commit(worktree(), 2));
        assert_eq!(
            open.writes(),
            [ConfigEdit::WorktreePath(Some("../trees/{branch}".into()))]
        );

        // The commit scheduled for the same typing finds its generation spent.
        open.send(SettingsMessage::Commit(worktree(), 2));
        assert_eq!(open.writes().len(), 1);
    }

    #[test]
    fn editing_another_field_commits_the_one_edited_before() {
        let mut open = opened();
        open.send(SettingsMessage::Edit(
            worktree(),
            "../trees/{branch}".into(),
        ));
        open.send(SettingsMessage::Edit(
            SettingField::LinkOpener,
            "firefox".into(),
        ));

        assert_eq!(
            open.writes(),
            [ConfigEdit::WorktreePath(Some("../trees/{branch}".into()))]
        );
        // More typing in the same field commits nothing early.
        open.send(SettingsMessage::Edit(
            SettingField::LinkOpener,
            "firefox -P".into(),
        ));
        assert_eq!(open.writes().len(), 1);
    }

    #[test]
    fn the_edit_schedules_its_commit_after_the_delay() {
        let mut open = opened();
        let task = app_update(
            &mut open.plain.state,
            Message::Settings(SettingsMessage::Edit(worktree(), "x".into())),
        );
        assert_eq!(task.units(), 1);
        assert_eq!(COMMIT_AFTER, Duration::from_millis(500));
        assert!((WIDTH - 760.0).abs() < f32::EPSILON);
    }

    #[test]
    fn the_toggle_the_reload_and_the_sections_reach_the_core() {
        let mut open = opened();
        open.send(SettingsMessage::ToggleUpdateCheck);
        assert_eq!(open.writes(), [ConfigEdit::UpdateCheck(false)]);

        open.send(SettingsMessage::Section(Section::Backends));
        assert_eq!(open.plain.state.settings_ui.section, Section::Backends);

        let reads = |open: &Opened| {
            open.port
                .calls()
                .iter()
                .filter(|call| matches!(call, ConfigCall::Read(_)))
                .count()
        };
        let before = reads(&open);
        open.send(SettingsMessage::Reload);
        assert_eq!(reads(&open), before + 1);

        open.send(SettingsMessage::Close);
        assert!(open.plain.state.app.settings().is_none());
    }

    #[test]
    fn the_switch_flips_the_check_for_updates() {
        let open = opened();
        let mut ui = simulator(app_view(&open.plain.state));
        ui.click(Id::new("settings-update-check")).unwrap();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [Message::Settings(SettingsMessage::ToggleUpdateCheck)]
        );
    }

    #[test]
    fn leaving_a_field_commits_its_draft() {
        let leave: [SettingsMessage; 5] = [
            SettingsMessage::Close,
            SettingsMessage::Section(Section::Backends),
            SettingsMessage::ToggleUpdateCheck,
            SettingsMessage::Notify(NotifyEvent::Done),
            SettingsMessage::Reload,
        ];
        for message in leave {
            let mut open = opened();
            open.send(SettingsMessage::Edit(
                worktree(),
                "../trees/{branch}".into(),
            ));
            assert_eq!(open.writes(), []);

            open.send(message.clone());

            assert_eq!(
                open.writes().first(),
                Some(&ConfigEdit::WorktreePath(Some("../trees/{branch}".into()))),
                "{message:?}"
            );
            // The timer of that typing finds its generation spent.
            let generation = open.plain.state.settings_ui.generation;
            open.send(SettingsMessage::Commit(worktree(), generation - 1));
            assert!(open.writes().len() <= 2, "{message:?}");
        }
    }

    #[test]
    fn a_timer_of_an_earlier_opening_commits_nothing() {
        let mut open = opened();
        open.send(SettingsMessage::Edit(worktree(), "../a/{branch}".into()));
        let old = open.plain.state.settings_ui.generation;
        open.send(SettingsMessage::Close);
        let writes = open.writes().len();
        open.send(SettingsMessage::Open);
        assert!(open.plain.state.settings_ui.generation > old);

        // Closed and reopened, the first edit of the new opening is not the old timer's.
        open.send(SettingsMessage::Edit(worktree(), "../b/{branch}".into()));
        open.send(SettingsMessage::Commit(worktree(), old));
        assert_eq!(open.writes().len(), writes);
        // A commit that arrives while the dialog is closed is harmless: the core only
        // commits for a dialog that shows.
        open.send(SettingsMessage::Close);
        let queued = open.writes().len();
        let generation = open.plain.state.settings_ui.generation;
        open.send(SettingsMessage::Commit(worktree(), generation));
        assert_eq!(open.writes().len(), queued);
    }

    #[test]
    fn opening_again_starts_on_general() {
        let mut open = opened();
        open.send(SettingsMessage::Section(Section::Notifications));
        open.send(SettingsMessage::Close);
        open.send(SettingsMessage::Open);
        assert_eq!(open.plain.state.settings_ui.section, Section::General);
    }

    #[test]
    fn the_footer_counts_unsaved_changes() {
        assert_eq!(unsaved_label(0), None);
        assert_eq!(unsaved_label(1).as_deref(), Some("1 change not saved"));
        assert_eq!(unsaved_label(3).as_deref(), Some("3 changes not saved"));

        let mut open = opened();
        let mut ui = simulator(app_view(&open.plain.state));
        assert!(ui.find("1 change not saved").is_err());
        assert!(
            ui.find("Changes apply as you make them · running sessions keep theirs")
                .is_ok()
        );
        drop(ui);

        open.send(SettingsMessage::Edit(worktree(), "{nope}".into()));
        let mut ui = simulator(app_view(&open.plain.state));
        assert!(ui.find("1 change not saved").is_ok());
        drop(ui);

        open.send(SettingsMessage::Edit(
            SettingField::LinkOpener,
            "firefox".into(),
        ));
        let mut ui = simulator(app_view(&open.plain.state));
        assert!(ui.find("2 changes not saved").is_ok());
    }

    #[test]
    fn an_invalid_draft_shows_its_reason_with_not_saved_and_flags_general() {
        let mut open = opened();
        assert!(!flagged(open.dialog(), Section::General));
        open.send(SettingsMessage::Edit(worktree(), "{nope}".into()));
        open.send(SettingsMessage::Commit(worktree(), 1));

        let reason = open
            .dialog()
            .draft(worktree())
            .unwrap()
            .error
            .clone()
            .unwrap();
        let mut ui = simulator(app_view(&open.plain.state));
        assert!(ui.find(not_saved(&reason)).is_ok());
        assert!(flagged(open.dialog(), Section::General));
        assert!(!flagged(open.dialog(), Section::Backends));
        assert!(!flagged(open.dialog(), Section::Notifications));
    }

    #[test]
    fn a_text_field_edits_and_commits_on_enter() {
        let open = opened();
        let mut ui = simulator(app_view(&open.plain.state));
        ui.click(Id::new("link_opener")).unwrap();
        let _ = ui.typewrite("x");
        let _ = ui.tap_key(iced::keyboard::key::Named::Enter);
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [
                Message::Settings(SettingsMessage::Edit(SettingField::LinkOpener, "x".into())),
                Message::Settings(SettingsMessage::Commit(SettingField::LinkOpener, 0)),
            ]
        );
    }

    #[test]
    fn the_file_opener_is_a_text_field_after_the_link_opener() {
        let open = opened();
        let mut ui = simulator(app_view(&open.plain.state));
        let link = ui.find("Open links with").unwrap().bounds();
        let file = ui.find("Open files and folders with").unwrap().bounds();
        assert!(file.y > link.y, "{file:?} is not below {link:?}");
        drop(ui);

        let mut ui = simulator(app_view(&open.plain.state));
        ui.click(Id::new("file_opener")).unwrap();
        let _ = ui.typewrite("x");
        let _ = ui.tap_key(iced::keyboard::key::Named::Enter);
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [
                Message::Settings(SettingsMessage::Edit(SettingField::FileOpener, "x".into())),
                Message::Settings(SettingsMessage::Commit(SettingField::FileOpener, 0)),
            ]
        );
    }

    #[test]
    fn the_file_opener_shows_what_the_file_holds_and_a_bad_draft_as_not_saved() {
        let mut snapshot = valid(1);
        snapshot.values.file_opener = Some("code -g {path}:{line}".into());
        let mut open = opened_with(Ok(snapshot));
        let mut ui = simulator(app_view(&open.plain.state));
        assert!(ui.find("code -g {path}:{line}").is_ok());
        drop(ui);

        open.send(SettingsMessage::Edit(
            SettingField::FileOpener,
            "code {nope}".into(),
        ));
        open.send(SettingsMessage::Commit(SettingField::FileOpener, 1));
        let reason = open
            .dialog()
            .draft(SettingField::FileOpener)
            .unwrap()
            .error
            .clone()
            .unwrap();
        assert!(open.writes().is_empty());
        let mut ui = simulator(app_view(&open.plain.state));
        assert!(ui.find(not_saved(&reason)).is_ok());
        drop(ui);
        assert!(flagged(open.dialog(), Section::General));
    }

    #[test]
    fn a_problem_in_the_file_opener_leaves_only_that_setting_editable() {
        let open = opened_with(Ok(broken(ProblemAt::Setting("file_opener"))));
        let mut ui = simulator(app_view(&open.plain.state));
        ui.click(Id::new("link_opener")).unwrap();
        let _ = ui.typewrite("x");
        assert_eq!(ui.into_messages().count(), 0);

        let mut ui = simulator(app_view(&open.plain.state));
        ui.click(Id::new("file_opener")).unwrap();
        let _ = ui.typewrite("x");
        assert_eq!(ui.into_messages().count(), 1);
    }

    #[test]
    fn editing_the_file_opener_commits_the_field_edited_before_and_the_reverse() {
        let mut open = opened();
        open.send(SettingsMessage::Edit(
            SettingField::FileOpener,
            "code".into(),
        ));
        assert!(open.writes().is_empty());
        open.send(SettingsMessage::Edit(worktree(), "../t/{branch}".into()));
        assert_eq!(open.writes(), [ConfigEdit::FileOpener(Some("code".into()))]);
        // The worktree path waits for the write in flight.
        assert_eq!(open.dialog().unsaved(), 2);
    }

    #[test]
    fn leaving_inside_the_debounce_window_commits_a_pending_file_opener() {
        let mut open = opened();
        open.send(SettingsMessage::Edit(
            SettingField::FileOpener,
            "code".into(),
        ));
        open.send(SettingsMessage::Commit(SettingField::FileOpener, 0));
        assert!(open.writes().is_empty(), "a stale commit does nothing");
        open.send(SettingsMessage::Close);
        assert_eq!(open.writes(), [ConfigEdit::FileOpener(Some("code".into()))]);
    }

    #[test]
    fn the_file_problem_flags_the_section_it_lies_in() {
        for (at, general, backends, notifications) in [
            (ProblemAt::Setting("worktree_path"), true, false, false),
            (ProblemAt::Setting("link_opener"), true, false, false),
            (ProblemAt::Setting("file_opener"), true, false, false),
            (ProblemAt::Setting("notify"), false, false, true),
            (ProblemAt::Backends, false, true, false),
            (ProblemAt::File, true, false, false),
        ] {
            let open = opened_with(Ok(broken(at)));
            let dialog = open.dialog();
            assert_eq!(flagged(dialog, Section::General), general, "{at:?}");
            assert_eq!(flagged(dialog, Section::Backends), backends, "{at:?}");
            assert_eq!(
                flagged(dialog, Section::Notifications),
                notifications,
                "{at:?}"
            );
        }
        // An unreadable file marks the Backends section, whose rows it hides.
        let open = opened_with(Err(ConfigFileError::Io("denied".into())));
        assert!(flagged(open.dialog(), Section::Backends));
    }

    #[test]
    fn a_file_error_shows_reload_and_disables_controls() {
        let open = opened_with(Err(ConfigFileError::Io("denied".into())));
        let mut ui = simulator(app_view(&open.plain.state));
        assert!(ui.find("denied").is_ok());

        // Nothing can be typed into the fields or flipped.
        ui.click(Id::new("worktree_path")).unwrap();
        let _ = ui.typewrite("x");
        ui.click(Id::new("settings-update-check")).unwrap();
        assert_eq!(ui.into_messages().count(), 0);

        let mut ui = simulator(app_view(&open.plain.state));
        ui.click("Reload").unwrap();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [Message::Settings(SettingsMessage::Reload)]
        );
    }

    #[test]
    fn a_problem_in_a_setting_leaves_only_that_setting_editable() {
        let open = opened_with(Ok(broken(ProblemAt::Setting("link_opener"))));
        let mut ui = simulator(app_view(&open.plain.state));
        assert!(ui.find("it is broken").is_ok());
        ui.click(Id::new("worktree_path")).unwrap();
        let _ = ui.typewrite("x");
        assert_eq!(ui.into_messages().count(), 0);

        let mut ui = simulator(app_view(&open.plain.state));
        ui.click(Id::new("link_opener")).unwrap();
        let _ = ui.typewrite("x");
        assert_eq!(ui.into_messages().count(), 1);
    }

    #[test]
    fn a_conflict_shows_its_banner_with_reload() {
        let mut open = opened();
        open.send(SettingsMessage::ToggleUpdateCheck);
        let request = open
            .port
            .calls()
            .into_iter()
            .find_map(|call| match call {
                ConfigCall::Write(request, _, _) => Some(request),
                _ => None,
            })
            .unwrap();
        let _task = app_update(
            &mut open.plain.state,
            Message::Config(Box::new(ConfigEvent::Refused {
                request,
                reason: WriteRefusal::Conflict,
            })),
        );

        let mut ui = simulator(app_view(&open.plain.state));
        assert!(ui.find("config.toml changed outside Partitur").is_ok());
        ui.click("Reload").unwrap();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [Message::Settings(SettingsMessage::Reload)]
        );
    }

    #[test]
    fn a_failed_toggle_shows_its_reason() {
        let mut open = opened();
        open.send(SettingsMessage::ToggleUpdateCheck);
        let request = open
            .port
            .calls()
            .into_iter()
            .find_map(|call| match call {
                ConfigCall::Write(request, _, _) => Some(request),
                _ => None,
            })
            .unwrap();
        let _task = app_update(
            &mut open.plain.state,
            Message::Config(Box::new(ConfigEvent::Refused {
                request,
                reason: WriteRefusal::Io("disk full".into()),
            })),
        );
        assert!(flagged(open.dialog(), Section::General));
        let mut ui = simulator(app_view(&open.plain.state));
        assert!(ui.find("disk full — not saved").is_ok());
    }

    #[test]
    fn the_title_shows_the_files_path_and_the_sidebar_its_sections() {
        let open = opened();
        let mut ui = simulator(app_view(&open.plain.state));
        assert!(ui.find("Settings").is_ok());
        assert!(ui.find("/home/me/.config/partitur/config.toml").is_ok());
        for section in Section::ALL {
            assert!(ui.find(section.label()).is_ok());
        }
        ui.click("Notifications").unwrap();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [Message::Settings(SettingsMessage::Section(
                Section::Notifications
            ))]
        );
    }

    #[test]
    fn not_saved_is_said_once() {
        assert_eq!(not_saved("bad"), "bad — not saved");
        assert_eq!(not_saved("bad — not saved"), "bad — not saved");
    }
}
