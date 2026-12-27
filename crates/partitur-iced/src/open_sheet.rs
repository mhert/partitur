//! The sheet that opens a folder on a host as a project.
//!
//! It holds a path field over the folders of the folder the field names. The field starts at the
//! user's home on the host. What follows its last slash narrows the list to the folders whose names
//! hold it, and what stands before it is the folder that is listed: at once after a click, and
//! [`ASK_AFTER`] the last key while it is typed. A click on a folder goes into it and one on `..`
//! leaves it. The host lists the folders, and an answer counts only while its folder is the one the
//! field names.
//!
//! *Open* and Enter open the folder the whole field names, on the host, and close the sheet. When
//! it is none, the error bar says so, as for a folder of this computer. While a single folder is
//! left in the list and the field does not name it whole, Enter goes into that one instead. Escape,
//! *Cancel* and a click beside the sheet close it.
//!
//! Opening the sheet connects its host. Until that is done, and once the connection is lost, the
//! sheet says so instead of listing folders, with the reason and *Connect*.

use std::thread;
use std::time::Duration;

use iced::widget::Widget as _;
use iced::widget::operation::Animation;
use iced::widget::operation::scrollable::{AbsoluteOffset, scroll_to};
use iced::widget::text::Wrapping;
use iced::widget::{Column, Id, Space, button, column, container, row, scrollable, text};
use iced::widget::{operation, text_input};
use iced::{Alignment, Element, Length, Task};
use partitur_core::{
    App, FilesAnswer, FilesAnswers, FilesQuery, HostId, HostState, Machine, MachinePath, Subfolder,
    Subfolders, typed_folder,
};

use crate::app::{BareKey, Message, State};
use crate::background::off_loop;
use crate::branch_controls::{PICKER_PADDING, field as input_style};
use crate::lookups::{self, Lookup};
use crate::sheet::{self, GAP, PADDING, TITLE_SIZE, WIDTH, sheet_style};
use crate::{style, theme};

/// How long typing in the path field rests before the folder it names is listed.
const ASK_AFTER: Duration = Duration::from_millis(150);

/// The id of the path field.
const FIELD: &str = "open-folder-path";

/// The id of the list of folders.
const LIST: &str = "open-folder-list";

/// The height of the list of folders, which does not change with what it holds.
const LIST_HEIGHT: f32 = 280.0;

/// The height of a row of the list.
const ROW_HEIGHT: f32 = 28.0;

/// The open sheet.
#[derive(Debug)]
pub(crate) struct OpenSheet {
    /// The host whose folder is opened.
    host: HostId,
    /// What the path field holds.
    typed: String,
    /// How often the field changed; a listing is asked for the count at the time it was scheduled,
    /// and not any more once the count moved on.
    generation: u64,
    /// The folder that was asked about last, over the connection there is.
    asked: Option<MachinePath>,
    /// What the host answered for that folder, or why it could not.
    listing: Option<Result<Subfolders, String>>,
    /// Why what was typed cannot be opened.
    error: Option<String>,
}

/// An interaction with the sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenMessage {
    /// The user typed into the path field.
    Input(String),
    /// The typing has rested: the folder it names is listed, unless the field changed again since
    /// the generation this message carries.
    Rested(u64),
    /// The user clicked a folder, or `..`.
    Enter(MachinePath),
    /// The user asked to connect the host.
    Connect,
    /// The user pressed Enter: the only folder that is left in the list is entered, unless the
    /// field names it whole; else the folder the field names is opened.
    Submit,
    /// The user asked to open the folder the field names.
    Open,
    /// The user closed the sheet.
    Close,
}

/// Opens the sheet for `host`, which is connected when it is not.
pub(crate) fn open(state: &mut State, host: HostId) -> Task<Message> {
    state.app.connect_host(&host);
    state.open = Some(OpenSheet {
        host,
        typed: "~/".to_owned(),
        generation: 0,
        asked: None,
        listing: None,
        error: None,
    });
    follow(state);
    to_the_field()
}

/// Applies `message`; without a sheet it means nothing.
pub(crate) fn update(state: &mut State, message: OpenMessage) -> Task<Message> {
    let Some(sheet) = &mut state.open else {
        return Task::none();
    };
    match message {
        OpenMessage::Input(typed) => {
            sheet.typed = typed;
            sheet.error = None;
            sheet.generation = sheet.generation.saturating_add(1);
            let generation = sheet.generation;
            if sheet.lists(&state.app) {
                return Task::none();
            }
            return Task::future(async move {
                // A thread that could not start asks at once, which only asks early.
                let _ = off_loop("open-folder", || thread::sleep(ASK_AFTER)).await;
                Message::Open(OpenMessage::Rested(generation))
            });
        }
        OpenMessage::Rested(generation) => {
            if sheet.generation == generation {
                ask(state);
            }
        }
        OpenMessage::Enter(folder) => {
            let machine = Machine::Host(sheet.host.clone());
            sheet.typed = written(&folder, state.app.home_on(&machine));
            sheet.error = None;
            sheet.generation = sheet.generation.saturating_add(1);
            ask(state);
            let top = AbsoluteOffset { x: 0.0, y: 0.0 };
            let to_the_top = scroll_to(Id::new(LIST), top, Animation::Instant);
            return Task::batch([to_the_top, to_the_field()]);
        }
        OpenMessage::Connect => {
            state.app.connect_host(&sheet.host);
        }
        OpenMessage::Submit => {
            let next = match sheet.only_match(&state.app) {
                Some(folder) => OpenMessage::Enter(folder),
                None => OpenMessage::Open,
            };
            return update(state, next);
        }
        OpenMessage::Open => {
            if !matches!(
                state_of(&state.app, &sheet.host),
                Some(HostState::Connected { .. })
            ) {
                return Task::none();
            }
            let machine = Machine::Host(sheet.host.clone());
            match typed_folder(&sheet.typed, &machine, state.app.home_on(&machine)) {
                Some(folder) => {
                    state.app.open_project(&folder);
                    state.open = None;
                }
                None => sheet.error = Some("a folder starts with / or ~/".to_owned()),
            }
        }
        OpenMessage::Close => state.open = None,
    }
    Task::none()
}

/// Brings the open sheet up to date with the connection to its host: the folder the field names is
/// asked about once it is there, and nothing that was asked before counts once it is lost.
pub(crate) fn follow(state: &mut State) {
    let Some(sheet) = &mut state.open else {
        return;
    };
    if let Some(HostState::Connected { .. }) = state_of(&state.app, &sheet.host) {
        let machine = Machine::Host(sheet.host.clone());
        if sheet.typed == "~/" && state.app.home_on(&machine).is_none() {
            "/".clone_into(&mut sheet.typed);
        }
        ask(state);
    } else {
        sheet.asked = None;
        sheet.listing = None;
    }
}

/// Takes the `answers` to the question for the folders of `folder`. An answer for another folder
/// than the one asked about last is dropped.
pub(crate) fn listed(state: &mut State, folder: &MachinePath, answers: FilesAnswers) {
    let Some(sheet) = &mut state.open else {
        return;
    };
    if sheet.asked.as_ref() != Some(folder) {
        return;
    }
    sheet.listing = Some(match answers.into_iter().next() {
        Some(Ok(FilesAnswer::Folders(listing))) if listing.folder == *folder => Ok(listing),
        Some(Err(error)) => Err(error.to_string()),
        _ => Err(format!("{} was not listed", folder.display())),
    });
}

/// What the bare `key` does while the sheet is open: Enter opens the folder and Escape closes the
/// sheet. Every other key does nothing, since the window under the sheet takes no keys.
pub(crate) fn press(state: &mut State, key: BareKey) -> Task<Message> {
    let message = match key {
        BareKey::Enter => OpenMessage::Submit,
        BareKey::Escape => OpenMessage::Close,
        BareKey::Tab
        | BareKey::BackTab
        | BareKey::ArrowDown
        | BareKey::ArrowUp
        | BareKey::N
        | BareKey::A
        | BareKey::D
        | BareKey::G
        | BareKey::F2
        | BareKey::Digit(_) => return Task::none(),
    };
    update(state, message)
}

/// Asks the host for the folders of the folder the field names, unless that was done already. A
/// field that names none asks nothing.
fn ask(state: &mut State) {
    let Some(sheet) = &mut state.open else {
        return;
    };
    if sheet.lists(&state.app)
        || !matches!(
            state_of(&state.app, &sheet.host),
            Some(HostState::Connected { .. })
        )
    {
        return;
    }
    let folder = sheet.folder(&state.app);
    sheet.asked.clone_from(&folder);
    sheet.listing = None;
    if let Some(folder) = folder {
        let query = FilesQuery::Folders(folder.clone());
        lookups::ask(state, vec![query], Lookup::Folders(folder));
    }
}

/// The state of `host`, `None` when the configuration does not name it any more.
fn state_of(app: &App, host: &HostId) -> Option<HostState> {
    let mut hosts = app.hosts().into_iter();
    hosts.find(|view| view.host == *host).map(|view| view.state)
}

/// The task that hands the path field the focus, with the cursor at the end of what it holds.
fn to_the_field() -> Task<Message> {
    Task::batch([
        operation::focus(FIELD),
        operation::text_input::move_cursor_to_end(FIELD),
    ])
}

/// `folder` as the field holds it: from `home` on when it lies in it, and with a slash at its end.
fn written(folder: &MachinePath, home: Option<&MachinePath>) -> String {
    let below = home.and_then(|home| folder.strip_prefix(home));
    let text = match below.map(|below| below.display().to_string()) {
        Some(below) if below.is_empty() => "~".to_owned(),
        Some(below) => format!("~/{below}"),
        None => folder.display().to_string(),
    };
    if text.ends_with('/') {
        text
    } else {
        format!("{text}/")
    }
}

/// The text of the folder to list and the text that narrows its list, of what was `typed`.
fn parts(typed: &str) -> (String, &str) {
    match typed.rsplit_once('/') {
        Some((folder, name)) => (format!("{folder}/"), name),
        None if typed == "~" => (typed.to_owned(), ""),
        None => (String::new(), typed),
    }
}

/// `name` on one line, whatever it holds.
fn on_one_line(name: &str) -> String {
    name.replace(char::is_control, " ")
}

impl OpenSheet {
    /// The folder whose folders the field asks for, `None` while it names none.
    fn folder(&self, app: &App) -> Option<MachinePath> {
        let machine = Machine::Host(self.host.clone());
        typed_folder(&parts(&self.typed).0, &machine, app.home_on(&machine))
    }

    /// The folders of `listing` whose names hold what is typed after the last slash.
    fn matching<'a>(&self, listing: &'a Subfolders) -> impl Iterator<Item = &'a Subfolder> {
        let wanted = parts(&self.typed).1.to_lowercase();
        listing.folders.iter().filter(move |each| {
            let name = each.path.file_name();
            name.is_some_and(|name| name.to_string_lossy().to_lowercase().contains(&wanted))
        })
    }

    /// The one folder the list shows for what is typed after the last slash; `None` when nothing
    /// is, when that is its whole name, and when there may be others.
    fn only_match(&self, app: &App) -> Option<MachinePath> {
        let typed = parts(&self.typed).1;
        let listing = self.listing.as_ref().filter(|_| self.lists(app))?;
        let listing = listing.as_ref().ok().filter(|listing| !listing.more)?;
        let mut matching = self.matching(listing);
        let only = matching.next().filter(|_| matching.next().is_none())?;
        let whole = only.path.file_name().is_some_and(|name| name == typed);
        (!typed.is_empty() && !whole).then(|| only.path.clone())
    }

    /// Whether the folder the field names is the one that was asked about last.
    fn lists(&self, app: &App) -> bool {
        self.asked.is_some() && self.asked == self.folder(app)
    }
}

/// `page` with the sheet over it.
pub(crate) fn view<'a>(
    page: Element<'a, Message>,
    app: &App,
    sheet: &'a OpenSheet,
) -> Element<'a, Message> {
    let state = state_of(app, &sheet.host);
    let connected = matches!(state, Some(HostState::Connected { .. }));
    let field = text_input("~/", &sheet.typed)
        .id(Id::new(FIELD))
        .on_input(|typed| Message::Open(OpenMessage::Input(typed)))
        .on_submit(Message::Open(OpenMessage::Submit))
        .padding(PICKER_PADDING)
        .size(theme::SMALL)
        .font(theme::MONO)
        .style(input_style);
    let below = match state {
        Some(HostState::Connected { .. }) => folders(app, sheet),
        Some(HostState::Connecting) => note("connecting…".to_owned()),
        Some(HostState::NotConnected { reason }) => away(reason),
        None => away(None),
    };
    let mut content = column![
        text(format!("Open a folder on {}", sheet.host))
            .size(TITLE_SIZE)
            .font(theme::UI_SEMIBOLD),
        field,
        container(below).height(LIST_HEIGHT).width(Length::Fill),
    ]
    .spacing(GAP);
    if let Some(error) = &sheet.error {
        content = content.push(
            text(error)
                .size(theme::SMALL)
                .style(style::ink(|tokens| tokens.failed.fg))
                .boxed(),
        );
    }
    let action = |label: &'static str, id: &'static str, look: Look, press: Option<OpenMessage>| {
        container(
            button(text(label).size(theme::SMALL))
                .padding([4, 12])
                .style(look)
                .on_press_maybe(press.map(Message::Open)),
        )
        .id(Id::new(id))
    };
    content = content.push(
        row![
            Space::new().width(Length::Fill),
            action(
                "Cancel",
                "open-folder-cancel",
                style::outlined_button,
                Some(OpenMessage::Close),
            ),
            action(
                "Open",
                "open-folder-open",
                style::primary_button,
                connected.then_some(OpenMessage::Open),
            ),
        ]
        .spacing(8)
        .boxed(),
    );
    let card = container(content)
        .width(WIDTH)
        .padding(PADDING)
        .style(sheet_style)
        .boxed();
    sheet::modal(
        page,
        card,
        Alignment::Center,
        0,
        Message::Open(OpenMessage::Close),
    )
}

/// How a button looks.
type Look = fn(&iced::Theme, button::Status) -> button::Style;

/// What stands in the place of the folders while the host is not connected: that, the `reason` and
/// the button that connects it.
fn away<'a>(reason: Option<String>) -> Element<'a, Message> {
    let connect = button(text("Connect").size(theme::SMALL))
        .padding([2, 10])
        .style(style::outlined_button)
        .on_press(Message::Open(OpenMessage::Connect));
    column![
        note(reason.unwrap_or_else(|| "not connected".to_owned())),
        container(connect).id(Id::new("open-folder-connect")),
    ]
    .spacing(8)
    .boxed()
}

/// The rows of the folder the field names: `..`, then its folders that hold what is typed after the
/// last slash.
fn folders<'a>(app: &App, sheet: &OpenSheet) -> Element<'a, Message> {
    let Some(folder) = sheet.folder(app) else {
        return note("a folder starts with / or ~/".to_owned());
    };
    let mut rows = Column::<Element<'_, Message>>::new();
    if let Some(parent) = folder.parent() {
        rows = rows.push(entry("..".to_owned(), false, "up", parent));
    }
    // What was asked about another folder is not of the one the field names now.
    let listing = sheet.listing.as_ref().filter(|_| sheet.lists(app));
    let Some(listing) = listing else {
        return rows.push(note("reading the folder…".to_owned())).boxed();
    };
    let listing = match listing {
        Ok(listing) => listing,
        Err(error) => {
            let error = text(error.clone()).size(theme::SMALL);
            let error = error.style(style::ink(|tokens| tokens.failed.fg));
            return rows.push(container(error).padding([4, 10]).boxed()).boxed();
        }
    };
    let mut shown = 0_usize;
    for each in sheet.matching(listing) {
        let name = each.path.file_name().unwrap_or_default().to_string_lossy();
        let id = shown.to_string();
        rows = rows.push(entry(on_one_line(&name), each.git, &id, each.path.clone()));
        shown = shown.saturating_add(1);
    }
    if shown == 0 {
        let none = if parts(&sheet.typed).1.is_empty() {
            "there are no folders in it"
        } else {
            "no folder has that in its name"
        };
        rows = rows.push(note(none.to_owned()));
    }
    if listing.more {
        rows = rows.push(note(format!(
            "there are more than these {}; type the path of any other",
            listing.folders.len()
        )));
    }
    scrollable(rows)
        .smooth_scroll(false)
        .id(Id::new(LIST))
        .width(Length::Fill)
        .height(Length::Fill)
        .boxed()
}

/// The row that goes to `folder`, called `name`, found by `id`.
fn entry<'a>(name: String, git: bool, id: &str, folder: MachinePath) -> Element<'a, Message> {
    let mut line = row![
        text(name).size(theme::SMALL).wrapping(Wrapping::None),
        Space::new().width(Length::Fill)
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    if git {
        line = line.push(text("git").size(theme::TINY).style(style::dim).boxed());
    }
    container(
        button(container(line).clip(true))
            .width(Length::Fill)
            .height(ROW_HEIGHT)
            .padding([6, 10])
            .style(style::row_button)
            .on_press(Message::Open(OpenMessage::Enter(folder))),
    )
    .id(Id::from(format!("open-folder-{id}")))
    .boxed()
}

/// A muted line in the place of the folders.
fn note<'a>(words: String) -> Element<'a, Message> {
    container(text(words).size(theme::SMALL).style(style::muted))
        .padding([4, 10])
        .boxed()
}

#[cfg(test)]
mod tests;
