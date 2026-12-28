//! The application: its state, the messages that change it, and the update, view and
//! subscription logic iced drives. The state keeps the current time, which a tick every 30
//! seconds brings up to date, so the tree's activity column tells how long ago each session
//! was active without asking the clock on every frame. At the start, the children that wait
//! for their orchestrator are reported to it; a report that fails shows in the error bar.
//! The state also holds the process environment clicked links are opened in. When Partitur
//! draws the window's frame itself, the state remembers whether the window is maximized, and
//! the window is moved, resized, minimized and closed through its own messages. It holds the
//! widget engine and the MCP App widgets of the shown session (see [`widgets`]), and the
//! window's scale factor, which it asks for at the start and follows as it changes. A tool
//! call goes to the core, and a drawing the core then has to show opens the viewer; closing
//! the viewer closes the page view it shows an HTML drawing in, and the window's resizes,
//! scale factor and the desktop's theme reach that view as they reach the widgets. A
//! session that leaves the tree, deleted or closed with its project, is forgotten by every
//! part of the state that keeps something per session ([`forget_sessions`]). The window's
//! focus and what the desktop notifier reports go to [`notices`], which also brings the
//! sessions' notices up to date after every message but the streamed ones and asks the desktop
//! for the user's attention when one was shown. The tick also lets the core start a due check
//! for a newer release, whose answers go to [`updates`], and the toolbar shows a pill while a
//! newer release is known and not dismissed. It holds the search port the search panel
//! sends its queries to, and the port's answers go to the panel (see [`jump`]).

use iced::widget::Widget as _;
use std::cell::OnceCell;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures::channel::mpsc::UnboundedReceiver;
use iced::theme::Mode;
use iced::widget::{column, image, operation};
use iced::{Element, Event, Subscription, Task, event, keyboard, system, time, window};
use partitur_core::{
    App, AppError, Attachments, BackendEvent, ConfigEvent, FilesEvent, GitEvent, HostEvent,
    NoAttachments, NoSearch, NotifierEvent, ProjectSettingsEvent, Search, SearchEvent, SessionId,
    StoreEvent, ToolCall, TreeModel, UpdatesEvent,
};
use partitur_process::ProcessEnv;
use partitur_widget_host::{NoWidgetHost, ViewId, WidgetHost, WidgetHostEvent};

use crate::branch_controls::ExistingPick;
use crate::chrome::{Chrome, Platform, WindowAction, chrome, resize_edges};
use crate::confirm_sheet::{self, ConfirmMessage, ConfirmSheet};
use crate::env_view::{self, EnvMessage};
use crate::jump::{self, JumpMessage, JumpState};
use crate::lookups::{self, Lookups};
use crate::new_session_sheet::{self, AwaitedSession, NewSessionMessage};
use crate::open_sheet::{self, OpenMessage, OpenSheet};
use crate::projects_view::{self, ProjectsMessage, ProjectsState};
use crate::quit_sheet::{self, QuitMessage};
use crate::review_view::{self, ReviewMessage, ReviewState};
use crate::session_view::{self, SessionMessage, SessionState, question};
use crate::settings_sheet::{self, SettingsMessage, SettingsUi};
use crate::spec_view::state::{self as flow, FlowMessage, FlowState};
use crate::viewer::{self, Prepared, Shown, Viewer};
use crate::widgets::{self, WidgetViewMessage, Widgets};
use crate::{bridge, layout, notices, previews, spec_view, theme, thumbnails, toolbar, updates};

/// The views the toolbar switches between.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    /// The open projects and their sessions.
    Projects,
    /// The selected session's transcript and prompt; disabled while no session is selected.
    Session,
    /// The design and the plan of the selected session's workflow; disabled for a session
    /// that reports none.
    Spec,
    /// What the selected session runs with; disabled while no session is selected.
    Env,
    /// The selected session's code review; disabled for a session that is not reviewed and
    /// has no review.
    Review,
}

impl Tab {
    /// The first tab after this one in the toolbar's order, after the last coming the first,
    /// that `enabled` lets through. The Projects tab is taken when no other tab is.
    pub(crate) fn next(self, enabled: impl Fn(Tab) -> bool) -> Self {
        let tabs = toolbar::TABS;
        let at = tabs.iter().position(|tab| *tab == self).unwrap_or(0);
        tabs.iter()
            .cycle()
            .skip(at + 1)
            .take(tabs.len())
            .copied()
            .find(|tab| enabled(*tab))
            .unwrap_or(Self::Projects)
    }

    /// The first tab before this one in the toolbar's order, before the first coming the
    /// last, that `enabled` lets through. The Projects tab is taken when no other tab is.
    pub(crate) fn previous(self, enabled: impl Fn(Tab) -> bool) -> Self {
        let tabs = toolbar::TABS;
        let at = tabs.iter().rev().position(|tab| *tab == self).unwrap_or(0);
        tabs.iter()
            .rev()
            .cycle()
            .skip(at + 1)
            .take(tabs.len())
            .copied()
            .find(|tab| enabled(*tab))
            .unwrap_or(Self::Projects)
    }
}

/// A key pressed without a modifier that the application answers to. Who answers depends on
/// what the window shows, which only [`update`] knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BareKey {
    /// Tab: the tab after the active one.
    Tab,
    /// Shift and Tab: the tab before the active one.
    BackTab,
    /// The down arrow: the row below the highlighted one.
    ArrowDown,
    /// The up arrow: the row above the highlighted one.
    ArrowUp,
    /// Enter: the highlighted row is opened, or a waiting gate, a review or a proposed split is
    /// approved.
    Enter,
    /// Escape: the viewer or the search panel closes, the open question on the Session tab is
    /// cancelled, or the open menu on the Review tab closes; failing those, on every tab but
    /// Projects, the current session's running turn stops.
    Escape,
    /// N: the new-session sheet opens.
    N,
    /// A: the highlighted session is archived.
    A,
    /// D: the highlighted session is deleted.
    D,
    /// G: the Spec tab of the session that has waited longest at a gate opens.
    G,
    /// F2: the highlighted session's title is edited.
    F2,
    /// A digit from 1 to 6: the option of that number on the open question's card is picked.
    Digit(u8),
}

/// A step through the sessions in the order the Projects tree lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Neighbour {
    /// The session above.
    Previous,
    /// The session below.
    Next,
}

/// How often the current time the activity column tells from is brought up to date.
const TICK: Duration = Duration::from_secs(30);

/// How often the application ticks while a check of an orchestrator's command is pending, so
/// that a check that takes too long times out within a second of its limit.
const CHECK_TICK: Duration = Duration::from_secs(1);

/// How often, while a copy button reads `Copied`, the Session tab checks whether that is over.
const COPY_FADE_TICK: Duration = Duration::from_millis(250);

/// Everything that changes the [`State`].
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    /// The backend reported something.
    Backend(BackendEvent),
    /// Something was heard of a host.
    Host(Box<HostEvent>),
    /// The git port reported the outcome of a request.
    Git(GitEvent),
    /// The store's queue reported a failed write or a load.
    Store(StoreEvent),
    /// The files port answered a request, such as the scan of a folder being opened.
    Files(FilesEvent),
    /// A session called one of Partitur's tools.
    Tool(ToolCall),
    /// The desktop's preference for light or dark, at start and whenever it changes.
    SystemTheme(Mode),
    /// The user picked a tab.
    SelectTab(Tab),
    /// The user pressed one of the bare keys.
    Key(BareKey),
    /// The user pressed Escape in a text field that took it: what is open closes as for
    /// [`BareKey::Escape`], but no turn stops.
    FieldEscape,
    /// A picker's menu opened (`true`) or closed (`false`); while one is open Escape stops no
    /// turn.
    Picker(bool),
    /// An interaction on the Projects tab.
    Projects(ProjectsMessage),
    /// The user picked a session, on any tab: the Session tab shows it.
    SelectSession(SessionId),
    /// The user asked for the session above or below the current one in the tree.
    NeighbourSession(Neighbour),
    /// An interaction on the Session tab.
    Session(SessionMessage),
    /// An interaction on the Env tab.
    Env(EnvMessage),
    /// An interaction with the current session's workflow.
    Flow(FlowMessage),
    /// An interaction on the Review tab.
    Review(ReviewMessage),
    /// An interaction with the search panel, or the request to open it.
    Jump(JumpMessage),
    /// An interaction with the settings dialog, or the request to open it.
    Settings(SettingsMessage),
    /// An interaction with the confirmation sheet.
    Confirm(ConfirmMessage),
    /// An interaction with the new-session sheet.
    NewSession(NewSessionMessage),
    /// An interaction with the sheet that opens a folder on a host.
    Open(OpenMessage),
    /// Something is to be shown to the user in the viewer over the window.
    Show(Shown),
    /// The viewer finished preparing the content asked for, or failed to.
    Shown(Shown, Result<Prepared, String>),
    /// The preview file of a sent image at the path was read and decoded, or could not be.
    Preview(PathBuf, Option<image::Handle>),
    /// The thumbnail of an attached image was decoded, or could not be.
    Thumbnail(PathBuf, Option<image::Handle>),
    /// The viewer is closed.
    CloseViewer,
    /// Something failed that the user should know about.
    Error(String),
    /// The user dismissed the error bar.
    DismissError,
    /// Time passed: the current time is read again.
    Tick,
    /// The window drew a frame, which ends a run that lasts until the first one.
    FrameDrawn,
    /// The user asked something of the window the system draws no decorations for.
    Window(WindowAction),
    /// The user answered whether to quit.
    Quit(QuitMessage),
    /// The left mouse button went down on the title bar outside its buttons; the first move
    /// that follows starts moving the window.
    BarPressed,
    /// The mouse moved over the title bar, or left it, while the bar was pressed.
    BarMoved,
    /// The left mouse button came up over the title bar.
    BarReleased,
    /// The window was resized: whether it is maximized is asked again.
    Resized,
    /// Whether the window is maximized, as the system answered.
    Maximized(bool),
    /// The widget engine reported something.
    Widget(WidgetHostEvent),
    /// The search port answered a search of the sessions' conversations.
    Search(SearchEvent),
    /// A widget's view in the transcript reported something.
    WidgetView(ViewId, WidgetViewMessage),
    /// The window's scale factor, at the start and whenever it changes.
    Rescaled(f32),
    /// The desktop notifier reported a click on a notice or a failure.
    Notifier(NotifierEvent),
    /// The window gained the focus (`true`) or lost it (`false`).
    Focus(bool),
    /// The update checker reported the latest release or a failure.
    Updates(UpdatesEvent),
    /// The config file port answered a request.
    Config(Box<ConfigEvent>),
    /// The project settings port answered a request.
    ProjectSettings(Box<ProjectSettingsEvent>),
    /// The user asked to open the page of the release the toolbar names.
    OpenUpdate,
    /// The user dismissed the release the toolbar names.
    DismissUpdate,
}

/// The state of the interface: the core [`App`] and what only the interface remembers.
pub struct State {
    pub(crate) app: App,
    /// The desktop's preference for light or dark, which picks the theme.
    pub(crate) mode: Mode,
    pub(crate) tab: Tab,
    /// The error the bar under the toolbar shows, until it is dismissed.
    pub(crate) error: Option<String>,
    /// The error of the new-session sheet's last action, which the sheet shows while it is
    /// open.
    pub(crate) sheet_error: Option<String>,
    /// The list of the new-session sheet's existing-branch picker, kept in step with the
    /// sheet after every message.
    pub(crate) existing_pick: ExistingPick,
    pub(crate) projects: ProjectsState,
    pub(crate) session: SessionState,
    /// The documents of the sessions' workflows, read in the background, and which one the
    /// Spec tab shows.
    pub(crate) flow: FlowState,
    /// What the Review tab remembers between frames: the part of the diff in view.
    pub(crate) review: ReviewState,
    /// The search panel, while it is open over the window.
    pub(crate) jump: Option<JumpState>,
    /// What the settings dialog remembers besides the core's drafts; the dialog shows while
    /// the core's does.
    pub(crate) settings_ui: SettingsUi,
    /// The sheet that confirms archiving or deleting a session, while it is open over the
    /// window.
    pub(crate) confirm: Option<ConfirmSheet>,
    /// The new session whose host is waited for, while its sheet is open.
    pub(crate) awaited: Option<AwaitedSession>,
    /// The sheet that opens a folder on a host, while it is open over the window.
    pub(crate) open: Option<OpenSheet>,
    /// Whether the sheet that asks before quitting is open, over whatever else is.
    pub(crate) quitting: bool,
    /// The viewer, while it is open over the window.
    pub(crate) viewer: Option<Viewer>,
    /// The current time in seconds since the Unix epoch, as of the start or the last tick.
    pub(crate) now: u64,
    /// The environment a configured link opener runs in; nothing added until [`crate::run`]
    /// hands over the application's.
    pub(crate) process_env: ProcessEnv,
    /// The window's frame: who draws its title bar, set by [`crate::run`].
    pub(crate) chrome: Chrome,
    /// Whether the window is maximized, as of its last resize; a maximized window has no
    /// edges to resize it by.
    pub(crate) maximized: bool,
    /// Whether the left mouse button is down on the title bar and the mouse has not moved
    /// since, which keeps a double click from moving the window.
    pub(crate) bar_pressed: bool,
    /// The engine that renders widgets; one that opens none until [`crate::run`] hands over
    /// the application's.
    pub(crate) widget_host: Box<dyn WidgetHost>,
    /// The widgets of the shown session.
    pub(crate) widgets: Widgets,
    /// The port the files attached to a prompt are kept through; one that keeps none until
    /// [`crate::run`] hands over the application's.
    pub(crate) attachments: Arc<dyn Attachments>,
    /// What the views asked of the files port and still wait for.
    pub(crate) lookups: Lookups,
    /// The port the search panel searches the sessions' conversations through; one that
    /// answers nothing until [`crate::run`] hands over the application's.
    pub(crate) search: Box<dyn Search>,
    /// The id of the search request sent last; the next one counts on from it.
    pub(crate) next_search: u64,
}

/// The initial state on the Projects tab with the tree's cursor on the current session, and
/// the task that learns the desktop's light or dark preference and the window's scale
/// factor, forwards every event `events` yields as a [`Message::Backend`] and every call
/// `tool_calls` yields as a [`Message::Tool`].
///
/// First the app reports the children that wait for their orchestrator
/// ([`App::report_waiting_at_start`]); a report waits for the transcripts it reads to load
/// in the background, the error of a report that failed is shown in the error bar, when it
/// arrives, and that child waits for the user. Then the sessions' notices take what holds as
/// their starting point ([`App::sync_notifications`]), so only the sessions found interrupted
/// at start notify for it.
pub fn boot(
    mut app: App,
    events: UnboundedReceiver<BackendEvent>,
    tool_calls: UnboundedReceiver<ToolCall>,
) -> (State, Task<Message>) {
    let mut error = None;
    report(&mut error, app.report_waiting_at_start());
    // A configuration that could not be read says so, whatever else the start reported.
    if let Some(failed) = app.take_config_error() {
        error = Some(failed);
    }
    // What holds now is what the sessions' notices are compared with from here on.
    app.sync_notifications();
    let state = State {
        projects: ProjectsState {
            cursor: app.current_session(),
            ..ProjectsState::default()
        },
        app,
        mode: Mode::default(),
        tab: Tab::Projects,
        error,
        sheet_error: None,
        existing_pick: ExistingPick::default(),
        session: SessionState::default(),
        flow: FlowState::default(),
        review: ReviewState::default(),
        jump: None,
        settings_ui: SettingsUi::default(),
        confirm: None,
        awaited: None,
        open: None,
        quitting: false,
        viewer: None,
        now: unix_seconds(),
        process_env: ProcessEnv::ready(Vec::new()),
        chrome: chrome(Platform::current()),
        maximized: false,
        bar_pressed: false,
        widget_host: Box::new(NoWidgetHost),
        attachments: Arc::new(NoAttachments),
        lookups: Lookups::default(),
        widgets: Widgets::default(),
        search: Box::new(NoSearch),
        next_search: 0,
    };
    let mode = system::theme().map(Message::SystemTheme);
    let scale = window::latest()
        .and_then(window::scale_factor)
        .map(Message::Rescaled);
    let tasks = [
        mode,
        scale,
        bridge::events(events),
        bridge::tool_calls(tool_calls),
    ];
    (state, Task::batch(tasks))
}

/// What [`update`] does around handling a message, decided for every kind of message in one
/// place: a new kind does not compile until it is given its place here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Follows {
    /// Whether the message can change the sessions in a way their events do not tell of, so
    /// the split cards are checked again when the sessions seen differ afterwards. The ports'
    /// events are left out, as are widget messages, which never change the sessions.
    watched: bool,
    /// Whether the message is one of those that arrive many times a second and change
    /// nothing the follow-up work looks at, so that work is left out.
    streaming: bool,
}

impl Follows {
    /// What follows `message`.
    fn of(message: &Message) -> Self {
        let (watched, streaming) = match message {
            Message::Widget(WidgetHostEvent::Frame { .. } | WidgetHostEvent::Cursor { .. })
            | Message::WidgetView(_, WidgetViewMessage::Input(_)) => (false, true),
            Message::Backend(_)
            | Message::Git(_)
            | Message::Store(_)
            | Message::Files(_)
            | Message::Widget(_)
            | Message::WidgetView(..)
            | Message::Search(_) => (false, false),
            Message::Review(ReviewMessage::Scrolled(_)) => (true, true),
            Message::Tool(_)
            | Message::SystemTheme(_)
            | Message::SelectTab(_)
            | Message::Key(_)
            | Message::FieldEscape
            | Message::Picker(_)
            | Message::Projects(_)
            | Message::SelectSession(_)
            | Message::NeighbourSession(_)
            | Message::Session(_)
            | Message::Env(_)
            | Message::Flow(_)
            | Message::Review(_)
            | Message::Jump(_)
            | Message::Settings(_)
            | Message::Confirm(_)
            | Message::NewSession(_)
            | Message::Open(_)
            | Message::Show(_)
            | Message::Shown(..)
            | Message::Preview(..)
            | Message::Thumbnail(..)
            | Message::CloseViewer
            | Message::Error(_)
            | Message::DismissError
            | Message::Tick
            | Message::FrameDrawn
            | Message::Window(_)
            | Message::Quit(_)
            | Message::BarPressed
            | Message::BarMoved
            | Message::BarReleased
            | Message::Resized
            | Message::Maximized(_)
            | Message::Rescaled(_)
            | Message::Notifier(_)
            | Message::Focus(_)
            | Message::Updates(_)
            | Message::Host(_)
            | Message::Config(_)
            | Message::ProjectSettings(_)
            | Message::OpenUpdate
            | Message::DismissUpdate => (true, false),
        };
        Self { watched, streaming }
    }
}

/// Applies `message` to `state` and returns the follow-up work for the runtime.
///
/// A backend or git event or a tool call the [`App`] rejects is logged and shown in the error
/// bar. Every backend event and tool call brings the current session's parsed answers up to
/// date, every git event has the split cards check their children again, and a git event that
/// finishes the new-session sheet's Create shows the new session.
///
/// The split cards also check their children again after any other message that created,
/// archived, restored or deleted a session or selected another one, since a child may not
/// share its checkout with a live session. Backend events are left out: they stream in
/// while an agent answers and never change which sessions there are.
///
/// When the Env tab opens or closes the core is told, so it reads the current session's
/// git state for the tab's Git card while the tab is open.
///
/// After every message that is not streamed (those named below), the new-session sheet's
/// existing-branch picker is kept in step with the branches the sheet offers, and the
/// sessions' desktop notices are brought up to date (see [`notices::sync`]), and whether
/// the paths the answers newly named exist is asked of the files port (see
/// [`session_view::check_paths`]).
///
/// After every message the Session tab brings the window of rows its transcript lays out up
/// to date, then the shown session's widgets follow (see [`widgets::sync`]), and the previews
/// of the images its prompts were sent with that were not asked for yet start loading off the
/// loop (see [`previews::sync`]); when the tab is shown again, its transcript stands at its
/// end. A widget's frame, the pointer's look it asks for and pointer input over a widget are
/// left out: they arrive many times a second, and none of them changes which entries there
/// are, how they are laid out or which widgets are read, nor any session's state, so no
/// notice can follow from them. Widget messages also never
/// change the sessions, so the split cards' re-check does not watch them. A change of tab closes the Projects
/// tab's title field, keeping the old title. A disabled tab is never left showing: the
/// Session tab takes the place of a disabled Spec or Review tab while a session is selected,
/// and the Projects tab takes the place of any other.
///
/// The viewer belongs to the session it was opened in: when another session is selected, or
/// none, it closes. What an agent asked to show opens in it after whatever message made it
/// ready: the tool call of the selected session, the answer that its picture was kept, the
/// selection of a session whose agent showed something meanwhile, or the arrival of that
/// session's history.
///
/// When the Session tab comes to show a session, by a switch of tab or because another
/// session was opened, the prompt box takes the focus, unless the session waits for a decision
/// a bare key makes there (see [`session_view::takes_bare_keys`]). While the viewer covers the
/// session it does not, and takes it when the viewer closes.
///
/// While the Review tab shows, the review it shows is loaded when the tab opens, when another
/// session is selected, when a new review can be decided and when the review shown has no load
/// yet (see [`review_view::follow`]).
pub fn update(state: &mut State, message: Message) -> Task<Message> {
    let Follows { watched, streaming } = Follows::of(&message);
    if let Message::Backend(event) = &message {
        widgets::observe(&mut state.widgets, event);
    }
    let before = watched.then(|| sessions_seen(&state.app));
    let tab = state.tab;
    let before_shown = shown(state);
    let reviewed = review_view::Followed::of(state);
    let task = dispatch(state, message);
    let popup = follow_viewer(state, before_shown.1.as_ref());
    if !tab_enabled(state, state.tab) {
        state.tab =
            if matches!(state.tab, Tab::Spec | Tab::Review) && tab_enabled(state, Tab::Session) {
                Tab::Session
            } else {
                Tab::Projects
            };
    }
    if before.is_some_and(|before| before != sessions_seen(&state.app)) {
        session_view::refresh_checks(state);
    }
    // A title field or the choice of a machine left open on the Projects tab would take keys on
    // its return.
    if tab != state.tab {
        state.projects.renaming = None;
        state.projects.machine = None;
    }
    // A picker's menu that closed with its page sends no word of it, so it holds Escape no
    // longer.
    if tab != state.tab || before_shown.1 != state.app.current_session() {
        state.session.picker_open = false;
    }
    // The Session tab is built anew when it is shown again, its transcript at the end.
    if tab != Tab::Session && state.tab == Tab::Session {
        session_view::shows_the_end(&mut state.session);
    }
    let (previews, notices, review) = if streaming {
        (Task::none(), Task::none(), Task::none())
    } else {
        new_session_sheet::sync(state);
        session_view::check_paths(state);
        (
            follow_up(state),
            notices::sync(state),
            review_view::follow(state, &reviewed),
        )
    };
    env_git(state, tab);
    let focus = if prompt_focus_due(&before_shown, &shown(state))
        && !session_view::takes_bare_keys(state)
    {
        operation::focus(session_view::PROMPT)
    } else {
        Task::none()
    };
    Task::batch([task, popup, previews, notices, review, focus])
}

/// What the window shows, as far as the prompt box's focus goes: the tab, the current session
/// and, on the Session tab, whether the user can type into its prompt box: its history has
/// loaded (a split waiting for Enter is known only then) and the viewer does not cover it.
type OnScreen = (Tab, Option<SessionId>, bool);

/// What `state` shows, as [`OnScreen`] describes; the view of the transcript is built only on
/// the Session tab.
fn shown(state: &State) -> OnScreen {
    let open = state.tab == Tab::Session
        && state.viewer.is_none()
        && state.app.session_view().is_some_and(|model| !model.loading);
    (state.tab, state.app.current_session(), open)
}

/// Whether the prompt box takes the focus after a message that changed what the window shows
/// from `before` to `after`: when the Session tab comes to show a session, shows another one,
/// or its session's history has just loaded or the viewer over it closed. Nothing while the
/// history still loads or the viewer is open.
fn prompt_focus_due(before: &OnScreen, after: &OnScreen) -> bool {
    after.0 == Tab::Session
        && after.1.is_some()
        && after.2
        && (before.0 != Tab::Session || before.1 != after.1 || !before.2)
}

/// What follows every message that is not streamed, as [`update`] describes: the current
/// session's composer exists, the Session tab's window of rows, the widgets and the previews follow the current session, whose view
/// is built once for all three, and the thumbnails follow its composer's attachments. Returns
/// the work that loads the previews and the thumbnails.
pub(crate) fn follow_up(state: &mut State) -> Task<Message> {
    // The view has only `&State`, so the shown session's composer is made here.
    if let Some(current) = state.app.current_session() {
        session_view::composer_mut(&mut state.session, &state.app, &current);
    }
    let model = state.app.session_view();
    let model = model.as_ref();
    session_view::keep_window(&mut state.session, state.tab, model);
    widgets::sync(
        &mut state.widgets,
        state.widget_host.as_ref(),
        state.mode,
        state.tab,
        &state.session,
        model,
    );
    let previews = previews::sync(&mut state.session.previews, model);
    let session = &mut state.session;
    let attachments = state
        .app
        .current_session()
        .and_then(|current| session.composers.get(&current))
        .map(|composer| composer.attachments.as_slice())
        .unwrap_or_default();
    let thumbnails = thumbnails::sync(&mut session.thumbnails, attachments);
    Task::batch([previews, thumbnails])
}

/// Tells the core whether the Env tab is open after a message that left `before` showing,
/// when that changed: opening the tab reads the current session from git. Every way to
/// select another session leaves the Env tab, so the session shown there changes only as the
/// tab opens.
fn env_git(state: &mut State, before: Tab) {
    let open = state.tab == Tab::Env;
    if (before == Tab::Env) == open {
        return;
    }
    state.app.set_env_open(open);
}

/// What the split cards' checks depend on among the sessions: the current one and every
/// live one. Cheap enough to take before and after every keystroke.
fn sessions_seen(app: &App) -> (Option<SessionId>, Vec<SessionId>) {
    (app.current_session(), app.live_sessions())
}

/// Applies what was heard of a host. The split cards of its sessions ask again, since they can be
/// checked only while it is connected, settings that waited for it may have added entries, the
/// sheet that opens a folder on it lists its folders, and those of a new session and of one that is
/// deleted offer what they could not before.
fn host_event(state: &mut State, event: HostEvent) -> Task<Message> {
    let delete_waits = confirm_sheet::waits_for_host(state);
    state.app.apply_host_event(event);
    open_sheet::follow(state);
    new_session_sheet::follow(state);
    confirm_sheet::follow(state, delete_waits);
    show_config_error(state);
    session_view::refresh_checks(state);
    session_view::sync_markdown(state);
    Task::none()
}

/// Shows what went wrong with a host whose settings are closed in the error bar.
fn show_config_error(state: &mut State) {
    if let Some(failed) = state.app.take_config_error() {
        state.error = Some(failed);
    }
}

/// Applies what git answered, which the split cards and the new-session sheet then take in.
fn git_event(state: &mut State, event: GitEvent) -> Task<Message> {
    let was_creating = state.app.draft().is_some_and(|draft| draft.creating);
    if let Err(error) = state.app.apply_git_event(event) {
        tracing::warn!(%error, "a git event could not be applied");
        state.error = Some(error.to_string());
    }
    // The split cards take in what git answered: a reading, or an approval ended.
    session_view::refresh_checks(state);
    new_session_sheet::after_git(state, was_creating)
}

/// Applies what the files port answered: a folder being opened becomes its project, or the
/// error bar says why it could not be opened; a session's files are kept for its Env tab and
/// its first prompt, which goes out then, or the error bar says why it could not. The split
/// cards take in whether the folders their worktrees would go to exist.
fn files_event(state: &mut State, event: FilesEvent) -> Task<Message> {
    if let Err(error) = state.app.apply_files_event(event) {
        tracing::warn!(%error, "an answer of the files port could not be applied");
        state.error = Some(error.to_string());
    }
    session_view::refresh_checks(state);
    // A picture an agent showed is recorded once its copy is kept.
    session_view::sync_markdown(state);
    lookups::answered(state)
}

/// Keeps the viewer with the session it belongs to, as [`update`] describes: closes it when
/// the current session is no longer `before`, and opens it on what an agent asked to show, if
/// anything waits.
fn follow_viewer(state: &mut State, before: Option<&SessionId>) -> Task<Message> {
    if state.app.current_session().as_ref() != before {
        viewer::close(state);
    }
    state.app.take_shown().map_or_else(Task::none, |shown| {
        viewer::show(state, viewer::shown_for(&shown))
    })
}

/// Applies what the store's queue reported: a failed write or load shows in the error bar,
/// while what a write would have saved is shown all the same. A loaded transcript's answers
/// are parsed and its undecided proposals get their drafts, as after a backend event.
fn store_event(state: &mut State, event: StoreEvent) -> Task<Message> {
    if let Err(error) = state.app.apply_store_event(event) {
        tracing::warn!(%error, "a store command failed");
        state.error = Some(error.to_string());
    }
    // A loaded transcript brings its entries, and what waited for it may add more.
    session_view::sync_markdown(state);
    flow::sync(state);
    Task::none()
}

/// Reads the time again and lets the core start a check for a newer release that is due.
fn tick(state: &mut State) -> Task<Message> {
    state.now = unix_seconds();
    state.app.tick();
    Task::none()
}

/// Applies `message` to `state` as [`update`] describes, without the re-check that follows
/// a change of the sessions.
#[expect(
    clippy::too_many_lines,
    reason = "one arm per message, each handing it on to its module"
)]
fn dispatch(state: &mut State, message: Message) -> Task<Message> {
    match message {
        Message::Backend(event) => {
            if let Err(error) = state.app.apply_event(event) {
                tracing::warn!(%error, "a backend event could not be applied");
                state.error = Some(error.to_string());
            }
            session_view::sync_markdown(state);
            flow::sync(state);
            Task::none()
        }
        Message::Host(event) => host_event(state, *event),
        Message::Git(event) => git_event(state, event),
        Message::Store(event) => {
            let indexed = matches!(event, StoreEvent::SearchIndexed);
            let task = store_event(state, event);
            if indexed {
                jump::indexed(state);
            }
            task
        }
        Message::Files(event) => files_event(state, event),
        Message::Tool(call) => {
            if let Err(error) = state.app.call_tool(call) {
                tracing::warn!(%error, "a tool call could not be handled");
                state.error = Some(error.to_string());
            }
            session_view::sync_markdown(state);
            flow::sync(state);
            Task::none()
        }
        Message::SystemTheme(mode) => system_theme(state, mode),
        // A sheet covers the window and keeps the user's attention: no shortcut reaches
        // the page under it.
        Message::SelectTab(_) | Message::Jump(JumpMessage::Open)
            if state.quitting
                || state.confirm.is_some()
                || state.viewer.is_some()
                || new_session_sheet::is_open(state)
                || state.app.settings().is_some() =>
        {
            Task::none()
        }
        // Stepping to another session waits for the search panel too, which lists them itself,
        // and the settings open over the page only, not over another sheet or the panel.
        Message::NeighbourSession(_) | Message::Settings(SettingsMessage::Open)
            if modal_open(state) =>
        {
            Task::none()
        }
        Message::NeighbourSession(step) => projects_view::neighbour(state, step),
        Message::SelectTab(tab) if !tab_enabled(state, tab) => Task::none(),
        Message::SelectTab(tab) => {
            state.tab = tab;
            if tab == Tab::Spec {
                flow::sync(state);
            }
            Task::none()
        }
        Message::Key(key) => press(state, key),
        // A pick closes a picker's menu without its `on_close`, and every pick is one of
        // these.
        Message::Session(_) | Message::NewSession(_) if state.session.picker_open => {
            state.session.picker_open = false;
            dispatch(state, message)
        }
        Message::FieldEscape => press_escape(state, false),
        Message::Picker(open) => {
            state.session.picker_open = open;
            Task::none()
        }
        Message::Projects(message) => projects_view::update(state, message),
        Message::SelectSession(session) => projects_view::select(state, session),
        Message::Session(message) => session_view::update(state, message),
        Message::Env(message) => env_view::update(state, message),
        Message::Flow(message) => flow::update(state, message),
        Message::Review(message) => review_view::update(state, message),
        Message::Jump(message) => jump::update(state, message),
        Message::Settings(message) => settings_sheet::update(state, message),
        Message::Search(event) => {
            jump::found(state, event);
            Task::none()
        }
        Message::Confirm(message) => confirm_sheet::update(state, message),
        Message::Show(shown) => viewer::show(state, shown),
        Message::Shown(asked, result) => {
            viewer::shown(state, &asked, result);
            Task::none()
        }
        Message::Preview(path, picture) => previews::landed(state, path, picture),
        Message::Thumbnail(path, picture) => {
            state.session.thumbnails.keep(&path, picture);
            Task::none()
        }
        Message::CloseViewer => {
            viewer::close(state);
            Task::none()
        }
        Message::Open(message) => open_sheet::update(state, message),
        Message::NewSession(message) => new_session_sheet::update(state, message),
        Message::Error(error) => {
            state.error = Some(error);
            Task::none()
        }
        Message::DismissError => {
            state.error = None;
            Task::none()
        }
        Message::Tick => tick(state),
        Message::FrameDrawn => iced::exit(),
        Message::Window(action) => {
            state.bar_pressed = false;
            if action == WindowAction::Close {
                quit_sheet::close(state)
            } else {
                window_task(action)
            }
        }
        Message::Quit(message) => quit_sheet::update(state, message),
        Message::BarPressed => {
            state.bar_pressed = true;
            Task::none()
        }
        Message::BarMoved if std::mem::take(&mut state.bar_pressed) => {
            window_task(WindowAction::Drag)
        }
        Message::BarMoved => Task::none(),
        Message::BarReleased => {
            state.bar_pressed = false;
            Task::none()
        }
        Message::Resized => window::latest()
            .and_then(window::is_maximized)
            .map(Message::Maximized),
        Message::Maximized(maximized) => {
            state.maximized = maximized;
            Task::none()
        }
        message @ (Message::Widget(_) | Message::WidgetView(..) | Message::Rescaled(_)) => {
            widgets::update(state, message)
        }
        message @ (Message::Notifier(_) | Message::Focus(_)) => notices::update(state, message),
        Message::Config(event) => {
            state.app.apply_config_event(*event);
            show_config_error(state);
            Task::none()
        }
        Message::ProjectSettings(event) => {
            state.app.apply_project_settings_event(*event);
            Task::none()
        }
        message @ (Message::Updates(_) | Message::OpenUpdate | Message::DismissUpdate) => {
            updates::update(state, message)
        }
    }
}

/// Takes the desktop's preference `mode` for light or dark, and tells the open widgets.
fn system_theme(state: &mut State, mode: Mode) -> Task<Message> {
    state.mode = mode;
    widgets::theme_changed(state);
    Task::none()
}

/// The task that does what `action` asks of the latest window, which is the only one. Closing it
/// is up to the [`quit_sheet`].
fn window_task(action: WindowAction) -> Task<Message> {
    window::latest().and_then(move |id| match action {
        WindowAction::Drag => window::drag(id),
        WindowAction::ToggleMaximize => window::toggle_maximize(id),
        WindowAction::Minimize => window::minimize(id, true),
        WindowAction::Menu => window::show_system_menu(id),
        WindowAction::Resize(direction) => window::drag_resize(id, direction),
        WindowAction::Close => Task::none(),
    })
}

/// Forgets what the tabs remember about `sessions`, which left the tree, so nothing of a
/// deleted session lingers: the Session tab's drafts, caches and previews, the Spec tab's
/// documents and the widgets reported as loading.
pub(crate) fn forget_sessions(state: &mut State, sessions: &[SessionId]) {
    state.session.forget(sessions);
    state.flow.forget(sessions);
    state.widgets.forget(sessions);
}

/// Whether `tab` is enabled: the Projects tab always, the Session and Env tabs while a
/// session is selected, the Spec tab while the current session reports a workflow, and the
/// Review tab while it is reviewed or has reviews.
/// Asked on every frame, so it builds no view of the transcript.
pub(crate) fn tab_enabled(state: &State, tab: Tab) -> bool {
    match tab {
        Tab::Projects => true,
        Tab::Session | Tab::Env => state.app.current_session().is_some(),
        Tab::Spec => state.app.current_workflow().is_some(),
        Tab::Review => state.app.has_reviews(),
    }
}

/// The current time in seconds since the Unix epoch; `0` for a clock set before it.
fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Hands the bare `key` to whoever answers to it now: the sheet that asks before quitting, the
/// viewer, the new-session sheet, the confirmation sheet or the search panel while it is open, then
/// the title field of the Projects tab while it is open (Enter commits it, Escape cancels it and
/// every other key is ignored), else the tabs (Tab cycles them forward and Shift+Tab back, skipping
/// the disabled ones), the Session tab (Enter approves the gate the session waits at, or else a
/// proposed split; Escape cancels the open question and the digits 1 to 6 pick its options), the
/// Spec tab (Enter approves only the gate), the Review tab (Enter approves only the review; Enter
/// and Escape close its open menu), Escape on every tab but Projects when nothing above took it (it
/// stops the current session's running turn), G (on every tab: the Spec tab of the oldest waiting
/// gate) and the Projects tab's tree (the arrow keys, Enter, N, A, D and F2).
fn press(state: &mut State, key: BareKey) -> Task<Message> {
    if key == BareKey::Escape {
        return press_escape(state, true);
    }
    press_key(state, key)
}

/// What Escape does, as [`press`] describes; it stops the running turn only when `may_stop`
/// holds (a text field other than the prompt box did not take it) and no picker's menu is
/// open.
fn press_escape(state: &mut State, may_stop: bool) -> Task<Message> {
    let taken = state.quitting
        || state.viewer.is_some()
        || new_session_sheet::is_open(state)
        || state.confirm.is_some()
        || state.open.is_some()
        || state.jump.is_some()
        || state.app.settings().is_some()
        || (state.tab == Tab::Projects
            && (state.projects.renaming.is_some() || state.projects.machine.is_some()))
        || (state.tab == Tab::Session && state.app.current_question().is_some())
        || (state.tab == Tab::Review && review_view::menu_open(state));
    if taken {
        return press_key(state, BareKey::Escape);
    }
    if may_stop && !state.session.picker_open && state.tab != Tab::Projects {
        return session_view::stop(state);
    }
    Task::none()
}

/// Hands every bare key on as [`press`] describes, Escape only to what is open.
fn press_key(state: &mut State, key: BareKey) -> Task<Message> {
    if state.quitting {
        return quit_sheet::press(state, key);
    }
    if state.viewer.is_some() {
        return viewer::press(state, key);
    }
    if new_session_sheet::is_open(state) {
        return new_session_sheet::press(state, key);
    }
    if state.confirm.is_some() {
        return confirm_sheet::press(state, key);
    }
    if state.open.is_some() {
        return open_sheet::press(state, key);
    }
    if state.jump.is_some() {
        return jump::press(state, key);
    }
    if state.app.settings().is_some() {
        return settings_sheet::press(state, key);
    }
    if state.tab == Tab::Projects && state.projects.renaming.is_some() {
        let rename = match key {
            BareKey::Enter => ProjectsMessage::CommitRename,
            BareKey::Escape => ProjectsMessage::CancelRename,
            _ => return Task::none(),
        };
        return projects_view::update(state, rename);
    }
    if state.tab == Tab::Projects
        && state.projects.machine.is_some()
        && let Some(message) = projects_view::press_machine(key)
    {
        return projects_view::update(state, message);
    }
    let tree_key = match key {
        BareKey::Tab => {
            state.tab = state.tab.next(|tab| tab_enabled(state, tab));
            return Task::none();
        }
        BareKey::BackTab => {
            state.tab = state.tab.previous(|tab| tab_enabled(state, tab));
            return Task::none();
        }
        BareKey::Escape if state.tab == Tab::Session && state.app.current_question().is_some() => {
            return question::press_escape(state);
        }
        BareKey::Digit(digit) if state.tab == Tab::Session => {
            return question::press_digit(state, digit);
        }
        BareKey::Escape if state.tab == Tab::Review && review_view::menu_open(state) => {
            return review_view::press_escape(state);
        }
        BareKey::Escape | BareKey::Digit(_) => return Task::none(),
        BareKey::Enter if state.tab == Tab::Session => return flow::press_enter(state),
        BareKey::Enter if state.tab == Tab::Spec => return flow::press_enter_on_spec(state),
        BareKey::Enter if state.tab == Tab::Review => return review_view::press_enter(state),
        BareKey::A => ProjectsMessage::ArchiveAtCursor,
        BareKey::D => ProjectsMessage::DeleteAtCursor,
        BareKey::G => return flow::next_gate(state),
        BareKey::ArrowDown => ProjectsMessage::CursorDown,
        BareKey::ArrowUp => ProjectsMessage::CursorUp,
        BareKey::Enter => ProjectsMessage::OpenCursor,
        BareKey::N => ProjectsMessage::NewSessionAtCursor,
        BareKey::F2 => match (&state.projects.cursor, state.tab) {
            (Some(cursor), Tab::Projects) => ProjectsMessage::StartRename(cursor.clone()),
            _ => return Task::none(),
        },
    };
    projects_view::update(state, tree_key)
}

/// The window: the toolbar, the error bar when there is an error, and the active tab; over
/// it the viewer, the new-session sheet, the confirmation sheet, the open sheet or the search panel
/// while it is open. Under the system's frame that covers the toolbar too. When the toolbar is the
/// title bar it covers only what lies below the toolbar, whose window buttons and dragging keep
/// working while its tabs and search button do nothing. When the toolbar draws the window's buttons
/// and the window is not maximized, the edges that resize it lie over everything.
pub fn view(state: &State) -> Element<'_, Message> {
    let window = overlaid(state);
    if state.chrome.controls && !state.maximized {
        resize_edges(window)
    } else {
        window
    }
}

/// The toolbar and the page with the viewer, the new-session sheet, the confirmation sheet or
/// the search panel over it while it is open, as [`view`] describes. The tree is built only for
/// the Projects tab and the search panel, once for both.
fn overlaid(state: &State) -> Element<'_, Message> {
    let no_session = || layout::empty("No session selected");
    let tree = OnceCell::new();
    let tree = || tree.get_or_init(|| state.app.tree());
    let approvable = state.app.approvable_gate().is_some();
    let body = match state.tab {
        Tab::Projects => projects_view::view(tree(), &state.projects, &state.app, state.now),
        Tab::Session => state.app.session_view().map_or_else(no_session, |model| {
            session_view::view(
                &model,
                &state.session,
                &state.widgets,
                approvable,
                theme::tokens_for(state.mode),
            )
        }),
        Tab::Spec => state
            .app
            .session_view()
            .filter(|model| model.workflow.is_some())
            .map_or_else(no_session, |model| {
                spec_view::view(
                    &model,
                    &state.flow,
                    approvable,
                    theme::tokens_for(state.mode),
                )
            }),
        Tab::Env => state
            .app
            .current_session()
            .zip(state.app.env_view())
            .map_or_else(no_session, |(session, model)| {
                env_view::view(
                    &session,
                    &model,
                    state.app.session_home(&session),
                    approvable,
                    theme::tokens_for(state.mode),
                )
            }),
        Tab::Review => state.app.session_view().map_or_else(no_session, |session| {
            state.app.review_view().map_or_else(
                || layout::empty("No review yet"),
                |model| {
                    review_view::view(
                        &session,
                        &model,
                        state.app.approvable_review().is_some(),
                        &state.review,
                    )
                },
            )
        }),
    };

    let bar = toolbar::toolbar(
        state.tab,
        |tab| tab_enabled(state, tab),
        modal_open(state),
        state.chrome,
        state.maximized,
        state.bar_pressed,
        state
            .app
            .update_notice()
            .map(|notice| notice.version.to_string()),
    );
    // As the title bar the toolbar stays out from under the sheets, so the window can still
    // be moved and closed.
    let (title_bar, mut page) = if state.chrome.drags {
        (
            Some(bar),
            iced::widget::Column::<Element<'_, Message>>::new(),
        )
    } else {
        (None, column![bar])
    };
    if let Some(error) = &state.error {
        page = page.push(layout::error_bar(error));
    }
    let page = covered(state, page.push(body).boxed(), tree);
    match title_bar {
        Some(bar) => column![bar, page].boxed(),
        None => page,
    }
}

/// Whether the sheet that asks before quitting, the viewer, the new-session sheet, the confirmation
/// sheet, the open sheet or the search panel is open.
fn modal_open(state: &State) -> bool {
    state.quitting
        || state.viewer.is_some()
        || new_session_sheet::is_open(state)
        || state.confirm.is_some()
        || state.open.is_some()
        || state.jump.is_some()
        || state.app.settings().is_some()
}

/// `page` with the sheet that asks before quitting, the viewer, the new-session sheet, the
/// confirmation sheet, the open sheet or the search panel over it while it is open, the first of
/// them that is open; `tree` gives what the search panel lists, and is asked only while it is open.
fn covered<'a, 't>(
    state: &'a State,
    page: Element<'a, Message>,
    tree: impl FnOnce() -> &'t TreeModel,
) -> Element<'a, Message> {
    if state.quitting {
        return quit_sheet::view(page, &state.app.running_on_hosts());
    }
    if let Some(viewer) = &state.viewer {
        return viewer::view(page, viewer, &state.widgets);
    }
    if let Some(draft) = state.app.draft() {
        return new_session_sheet::view(
            page,
            &draft,
            &state.existing_pick,
            state.app.draft_home(),
            state.sheet_error.as_deref(),
            theme::tokens_for(state.mode),
        );
    }
    if let Some(awaited) = &state.awaited {
        return new_session_sheet::view_awaited(page, &state.app, awaited);
    }
    if let Some(sheet) = &state.confirm {
        return confirm_sheet::view(
            page,
            sheet,
            &confirm_sheet::lines(&state.app, sheet),
            state.app.session_home(&sheet.summary.id),
            state.error.as_deref(),
            theme::tokens_for(state.mode),
        );
    }
    if let Some(sheet) = &state.open {
        return open_sheet::view(page, &state.app, sheet);
    }
    if let Some(panel) = &state.jump {
        return jump::view(page, tree(), panel, state.app.search_indexed());
    }
    settings_sheet::view(
        page,
        &state.app,
        &state.settings_ui,
        theme::tokens_for(state.mode),
    )
}

/// The keyboard shortcuts (Ctrl+F opens the search panel; Ctrl+1 to Ctrl+5 select a tab;
/// Shift+Tab selects the tab before; Alt+↑ and Alt+↓ open the session above or below; the
/// bare keys Tab, the arrows, Enter, Escape, N, A, D, G, F2 and 1 to 6 go to whoever answers
/// to them), the files dropped on the window, the desktop's changes between light and dark,
/// the window's changes of its scale factor and of its focus, a tick every 30 seconds (every
/// second while a check of an orchestrator's command is pending) and,
/// while a prompt draft is unsaved, a tick every [`DRAFT_TICK`](session_view::DRAFT_TICK)
/// that saves it once it has been quiet. When the toolbar draws the window's buttons, every
/// resize of the window asks again whether it is maximized.
pub fn subscription(state: &State) -> Subscription<Message> {
    let mut subscriptions = vec![
        event::listen_with(key_message),
        event::listen_with(rescaled),
        event::listen_with(focus_message),
        event::listen_with(dropped),
        close_requests(),
        system::theme_changes().map(Message::SystemTheme),
        time::every(TICK).map(|_| Message::Tick),
    ];
    if state.session.unsaved_since.is_some() {
        subscriptions.push(
            time::every(session_view::DRAFT_TICK)
                .map(|now| Message::Session(SessionMessage::DraftTick(now))),
        );
    }
    if state.app.checks_pending() {
        subscriptions.push(time::every(CHECK_TICK).map(|_| Message::Tick));
    }
    if state.chrome.controls {
        subscriptions.push(window::resize_events().map(|_| Message::Resized));
    }
    if state.session.copied.is_some() {
        subscriptions.push(
            time::every(COPY_FADE_TICK)
                .map(|_| Message::Session(crate::session_view::SessionMessage::CopyFade)),
        );
    }
    Subscription::batch(subscriptions)
}

/// What the keyboard `event` asks for, given whether a widget took it (`status`).
///
/// A shortcut counts only when no widget took its key, with one exception: a focused text
/// field takes Escape to give up the focus, and the search panel's field has the focus while
/// the panel is open, yet Escape closes the panel all the same. Such an Escape is a
/// [`Message::FieldEscape`], which closes what is open but stops no turn. The prompt box
/// leaves Escape to the window, so there it stops the turn.
pub(crate) fn key_message(
    event: Event,
    status: event::Status,
    _window: window::Id,
) -> Option<Message> {
    let Event::Keyboard(event) = event else {
        return None;
    };
    let message = shortcut(event)?;
    if status == event::Status::Ignored {
        return Some(message);
    }
    (message == Message::Key(BareKey::Escape)).then_some(Message::FieldEscape)
}

/// The window's new scale factor, if `event` reports one.
#[expect(
    clippy::needless_pass_by_value,
    reason = "`event::listen_with` hands the event over by value"
)]
fn rescaled(event: Event, _status: event::Status, _window: window::Id) -> Option<Message> {
    match event {
        Event::Window(window::Event::Rescaled(scale)) => Some(Message::Rescaled(scale)),
        _ => None,
    }
}

/// The system's requests to close the window, each taken as a press of the toolbar's button.
pub(crate) fn close_requests() -> Subscription<Message> {
    event::listen_with(close_requested)
}

/// What closes the window, if `event` is the system's request to.
#[expect(
    clippy::needless_pass_by_value,
    reason = "`event::listen_with` hands the event over by value"
)]
fn close_requested(event: Event, _status: event::Status, _window: window::Id) -> Option<Message> {
    matches!(event, Event::Window(window::Event::CloseRequested))
        .then_some(Message::Window(WindowAction::Close))
}

/// The file dropped on the window, if `event` reports one; iced reports each file of a drop
/// on its own.
fn dropped(event: Event, _status: event::Status, _window: window::Id) -> Option<Message> {
    match event {
        Event::Window(window::Event::FileDropped(path)) => {
            Some(Message::Session(SessionMessage::Dropped(path)))
        }
        _ => None,
    }
}

/// Whether the window gained or lost the focus, if `event` reports either.
#[expect(
    clippy::needless_pass_by_value,
    reason = "`event::listen_with` hands the event over by value"
)]
fn focus_message(event: Event, _status: event::Status, _window: window::Id) -> Option<Message> {
    match event {
        Event::Window(window::Event::Focused) => Some(Message::Focus(true)),
        Event::Window(window::Event::Unfocused) => Some(Message::Focus(false)),
        _ => None,
    }
}

/// The value of an `App` call, or `None` after logging its error and showing it in the
/// error bar.
///
/// Takes only the error bar, so the caller can borrow `state.app` for the call.
pub(crate) fn report<T>(error_bar: &mut Option<String>, result: Result<T, AppError>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(error) => {
            tracing::warn!(%error, "a command could not be applied");
            *error_bar = Some(error.to_string());
            None
        }
    }
}

/// What a key press asks for, if it is one of the shortcuts.
fn shortcut(event: keyboard::Event) -> Option<Message> {
    let keyboard::Event::KeyPressed {
        key,
        physical_key,
        modifiers,
        repeat,
        ..
    } = event
    else {
        return None;
    };
    // Only the bare keys count: with Alt or Ctrl held, Tab belongs to the desktop, and a
    // letter with a modifier is not the letter's shortcut.
    if modifiers.is_empty() {
        // A held Enter counts once: its first press can open an orchestrator's session, and
        // the presses that follow would approve the split proposed there.
        return bare_key(&key)
            .filter(|bare| !(repeat && *bare == BareKey::Enter))
            .map(Message::Key);
    }
    // Alt and an arrow, and only that, steps to the session above or below.
    if modifiers == keyboard::Modifiers::ALT {
        match key.as_ref() {
            keyboard::Key::Named(keyboard::key::Named::ArrowUp) => {
                return Some(Message::NeighbourSession(Neighbour::Previous));
            }
            keyboard::Key::Named(keyboard::key::Named::ArrowDown) => {
                return Some(Message::NeighbourSession(Neighbour::Next));
            }
            _ => {}
        }
    }
    // Shift and Tab, and only that, goes back through the tabs, held down like Tab.
    if modifiers == keyboard::Modifiers::SHIFT
        && key == keyboard::Key::Named(keyboard::key::Named::Tab)
    {
        return Some(Message::Key(BareKey::BackTab));
    }
    if jump_shortcut(&key, physical_key, modifiers) {
        return Some(Message::Jump(JumpMessage::Open));
    }
    if settings_shortcut(physical_key, modifiers) {
        return Some(Message::Settings(SettingsMessage::Open));
    }
    tab_shortcut(&key, physical_key, modifiers).map(Message::SelectTab)
}

/// The bare key that `key`, pressed without a modifier, is, if the application answers to
/// it.
///
/// The subscription cannot see what the window shows, so the keys are reported as they are
/// and [`update`] decides who answers.
pub(crate) fn bare_key(key: &keyboard::Key) -> Option<BareKey> {
    use keyboard::key::Named;

    match key.as_ref() {
        keyboard::Key::Named(Named::Tab) => Some(BareKey::Tab),
        keyboard::Key::Named(Named::ArrowDown) => Some(BareKey::ArrowDown),
        keyboard::Key::Named(Named::ArrowUp) => Some(BareKey::ArrowUp),
        keyboard::Key::Named(Named::Enter) => Some(BareKey::Enter),
        keyboard::Key::Named(Named::Escape) => Some(BareKey::Escape),
        keyboard::Key::Named(Named::F2) => Some(BareKey::F2),
        // Caps Lock types the capital without a modifier; it is still the bare key.
        keyboard::Key::Character(character) if character.eq_ignore_ascii_case("n") => {
            Some(BareKey::N)
        }
        keyboard::Key::Character(character) if character.eq_ignore_ascii_case("a") => {
            Some(BareKey::A)
        }
        keyboard::Key::Character(character) if character.eq_ignore_ascii_case("d") => {
            Some(BareKey::D)
        }
        keyboard::Key::Character(character) if character.eq_ignore_ascii_case("g") => {
            Some(BareKey::G)
        }
        keyboard::Key::Character(character) => match character {
            "1" => Some(BareKey::Digit(1)),
            "2" => Some(BareKey::Digit(2)),
            "3" => Some(BareKey::Digit(3)),
            "4" => Some(BareKey::Digit(4)),
            "5" => Some(BareKey::Digit(5)),
            "6" => Some(BareKey::Digit(6)),
            _ => None,
        },
        _ => None,
    }
}

/// Whether the key press is Ctrl and F (⌘F on macOS), which opens the search panel.
///
/// The letter is the one the key types on a Latin layout, so the shortcut sits on the same
/// key whatever script the layout types.
pub(crate) fn jump_shortcut(
    key: &keyboard::Key,
    physical_key: keyboard::key::Physical,
    modifiers: keyboard::Modifiers,
) -> bool {
    modifiers.command()
        && key
            .to_latin(physical_key)
            .is_some_and(|letter| letter.eq_ignore_ascii_case(&'f'))
}

/// Whether the key press is Ctrl and the comma key (⌘, on macOS), which opens the settings.
///
/// The physical key is read, so the shortcut sits on the same key whatever the layout types
/// there.
pub(crate) fn settings_shortcut(
    physical_key: keyboard::key::Physical,
    modifiers: keyboard::Modifiers,
) -> bool {
    modifiers == keyboard::Modifiers::COMMAND
        && physical_key == keyboard::key::Physical::Code(keyboard::key::Code::Comma)
}

/// The tab that Ctrl and a digit select: 1 to 5 in the toolbar's order.
///
/// The digit is read from the key's character. Only when the key types no digit (the digit
/// row of AZERTY types symbols) does the physical key in the digit's position count.
pub(crate) fn tab_shortcut(
    key: &keyboard::Key,
    physical_key: keyboard::key::Physical,
    modifiers: keyboard::Modifiers,
) -> Option<Tab> {
    if !modifiers.command() {
        return None;
    }
    match key.as_ref() {
        keyboard::Key::Character(character) if character.chars().all(|c| c.is_ascii_digit()) => {
            match character {
                "1" => Some(Tab::Projects),
                "2" => Some(Tab::Session),
                "3" => Some(Tab::Spec),
                "4" => Some(Tab::Env),
                "5" => Some(Tab::Review),
                _ => None,
            }
        }
        _ => match physical_key {
            keyboard::key::Physical::Code(keyboard::key::Code::Digit1) => Some(Tab::Projects),
            keyboard::key::Physical::Code(keyboard::key::Code::Digit2) => Some(Tab::Session),
            keyboard::key::Physical::Code(keyboard::key::Code::Digit3) => Some(Tab::Spec),
            keyboard::key::Physical::Code(keyboard::key::Code::Digit4) => Some(Tab::Env),
            keyboard::key::Physical::Code(keyboard::key::Code::Digit5) => Some(Tab::Review),
            _ => None,
        },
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

    use crate::test_support::simulator;
    use futures::channel::mpsc;
    use iced::keyboard::key;
    use iced::keyboard::{self, Key, Modifiers};
    use iced::widget::Id;
    use iced::{Point, Rectangle, Size};
    use partitur_core::testing::{
        Call, FixedClock, MemoryGit, MemoryStore, NotifierCall, ProjectSettingsCall,
        RecordingBackend, RecordingHostLinks, RecordingNotifier, RecordingReply, RecordingUpdates,
        ScriptedConfigFile, ScriptedProjectSettingsFile, host, single_claude,
    };
    use partitur_core::{
        AgentUpdate, App, BackendEvent, ConfigEvent, ConfigProblem, ConfigRequestId,
        ConfigSnapshot, ConfigValues, Drawing, DrawingKind, Fingerprint, GitRequestId,
        GlobalSettings, HostPart, NoticeKey, NotifierEvent, OrchestratorTool, PROPOSAL_RECORDED,
        PartiturTool, ProblemAt, ProjectSettings, ProjectSnapshot, ProjectValues, ProposedChild,
        QuestionId, Release, RepositoryId, SessionId, TranscriptRecord, UpdatesEvent, Version,
    };

    use std::collections::BTreeSet;

    use partitur_core::Store as _;

    use super::*;
    use crate::test_support::{orchestrated, plain};

    fn state() -> State {
        state_with_clock().0
    }

    /// [`state`] with a handle to the clock its app reads the time from.
    fn state_with_clock() -> (State, FixedClock) {
        let clock = FixedClock::default();
        let (backends, default) = single_claude();
        let memory = MemoryStore::new();
        let files =
            partitur_core::testing::MemoryFiles::on_disk().with_settings_from(memory.clone());
        let app = App::load(
            Box::new(RecordingBackend::default()),
            Box::new(memory.clone()),
            Box::new(memory),
            Box::new(MemoryGit::new()),
            Box::new(files.clone()),
            backends,
            default,
            GlobalSettings::default(),
            Box::new(clock.clone()),
        )
        .unwrap();
        (boot(app, mpsc::unbounded().1, mpsc::unbounded().1).0, clock)
    }

    /// Switches the update check of `state` on for the running version `running`, and returns
    /// the port that records the checks it is asked to start.
    fn updating(state: &mut State, running: &str) -> RecordingUpdates {
        let updates = RecordingUpdates::new();
        state
            .app
            .set_updates(Box::new(updates.clone()), Version::parse(running).unwrap());
        updates
    }

    /// Tells `state` that `version` is the latest release.
    fn found(state: &mut State, version: &str) {
        let release = Release {
            version: Version::parse(version).unwrap(),
            url: format!("https://example.test/releases/{version}"),
        };
        apply(state, [Message::Updates(UpdatesEvent::Latest(release))]);
    }

    /// A simulator of `state`'s window `width` logical pixels wide.
    fn at(state: &State, width: f32) -> iced_test::Simulator<'_, Message> {
        iced_test::Simulator::with_size(crate::settings(), Size::new(width, 800.0), view(state))
    }

    /// A simulator of `state`'s window wide enough to leave the pill its room.
    fn wide(state: &State) -> iced_test::Simulator<'_, Message> {
        at(state, 1200.0)
    }

    /// Whether the pill that names `version` shows in the toolbar of `state`.
    fn pill_shows(state: &State, version: &str) -> bool {
        let mut ui = wide(state);
        crate::test_support::shown(&mut ui, &format!("{version} is available")) > 0
    }

    /// Feeds every message through `update`, dropping the tasks: the simulator cannot run them.
    fn apply(state: &mut State, messages: impl IntoIterator<Item = Message>) {
        for message in messages {
            let _task = update(state, message);
        }
    }

    /// An orchestrated project whose child asked a question while its orchestrator was busy,
    /// loaded again from the same store, with every history failing to load when `corrupt`,
    /// and booted: the booted state and the orchestrator.
    fn booted_with_a_waiting_child(corrupt: bool) -> (State, SessionId, MemoryStore) {
        let mut orchestrated = orchestrated();
        let child = orchestrated.child.clone();
        let question = partitur_core::Question {
            text: "Merge or PR?".into(),
            options: ["Merge", "PR"]
                .into_iter()
                .map(|label| partitur_core::QuestionOption {
                    label: label.into(),
                    description: None,
                })
                .collect(),
        };
        crate::test_support::deliver_tool(
            &mut orchestrated.state,
            child.clone(),
            partitur_core::PartiturTool::AskUser(question),
        );
        crate::test_support::end_turn(&mut orchestrated.state, &child);
        assert_eq!(orchestrated.state.error, None);
        let store = orchestrated.store.clone();
        let orchestrator = orchestrated.orchestrator.clone();
        drop(orchestrated);
        let (backends, default) = single_claude();
        let files =
            partitur_core::testing::MemoryFiles::on_disk().with_settings_from(store.clone());
        let app = App::load(
            Box::new(RecordingBackend::default()),
            Box::new(store.clone()),
            Box::new(store.clone()),
            Box::new(MemoryGit::new()),
            Box::new(files.clone()),
            backends,
            default,
            GlobalSettings::default(),
            Box::new(partitur_core::testing::FixedClock::default()),
        )
        .unwrap();
        store.set_corrupt_updates(corrupt);
        let mut state = boot(app, mpsc::unbounded().1, mpsc::unbounded().1).0;
        crate::test_support::settle_store(&mut state, &store);
        store.set_corrupt_updates(false);
        (state, orchestrator, store)
    }

    #[test]
    fn boot_reports_a_waiting_child_to_its_orchestrator() {
        let (state, orchestrator, store) = booted_with_a_waiting_child(false);

        assert_eq!(state.error, None);
        assert!(
            store
                .load_records(store.project_of(&orchestrator).unwrap(), orchestrator)
                .unwrap()
                .iter()
                .any(|update| matches!(update, TranscriptRecord::ChildResult { .. }))
        );
    }

    #[test]
    fn a_report_that_fails_at_boot_shows_in_the_error_bar() {
        let (state, orchestrator, store) = booted_with_a_waiting_child(true);

        let error = state.error.unwrap();
        assert!(error.contains("simulated corruption"), "{error}");
        assert_eq!(state.app.tree().projects.len(), 1);
        assert!(
            !store
                .load_records(store.project_of(&orchestrator).unwrap(), orchestrator)
                .unwrap()
                .iter()
                .any(|update| matches!(update, TranscriptRecord::ChildResult { .. }))
        );
    }

    /// An app whose config port is `port`, as `main` hands it over.
    fn app_with_config_port(port: &ScriptedConfigFile) -> App {
        let (backends, default) = single_claude();
        let memory = MemoryStore::new();
        let files =
            partitur_core::testing::MemoryFiles::on_disk().with_settings_from(memory.clone());
        let mut app = App::load(
            Box::new(RecordingBackend::default()),
            Box::new(memory.clone()),
            Box::new(memory),
            Box::new(MemoryGit::new()),
            Box::new(files),
            backends,
            default,
            GlobalSettings::default(),
            Box::new(FixedClock::default()),
        )
        .unwrap();
        app.set_config_file(Box::new(port.clone()));
        app
    }

    #[test]
    fn a_host_event_reaches_the_app() {
        let mut plain = plain();
        let links = partitur_core::testing::RecordingHostLinks::new();
        let the_host = partitur_core::testing::host("host");
        let config = partitur_core::HostConfig {
            host: the_host.clone(),
            address: "host.test".parse().unwrap(),
            file_opener: None,
        };
        let app = &mut plain.state.app;
        app.set_hosts(Box::new(links.clone()), vec![config]);
        app.connect_host(&the_host);
        assert_eq!(app.hosts()[0].state, partitur_core::HostState::Connecting);

        let reason = "host does not answer".to_owned();
        apply(
            &mut plain.state,
            [Message::Host(Box::new(HostEvent::Lost {
                link: links.link(&the_host).unwrap(),
                host: the_host,
                reason: reason.clone(),
            }))],
        );

        let state = partitur_core::HostState::NotConnected {
            reason: Some(reason),
        };
        assert_eq!(plain.state.app.hosts()[0].state, state);
    }

    /// What an empty configuration holds.
    fn no_values() -> ConfigValues {
        ConfigValues {
            hosts: Vec::new(),
            worktree_path: None,
            link_opener: None,
            file_opener: None,
            command_check_model: None,
            notify: None,
            update_check: false,
            default: None,
            backends: Vec::new(),
            unresolved: BTreeSet::new(),
        }
    }

    #[test]
    fn a_host_that_is_not_paired_after_the_settings_closed_is_told_in_the_error_bar() {
        let (port, links) = (ScriptedConfigFile::new(), RecordingHostLinks::new());
        let mut app = app_with_config_port(&port);
        app.set_hosts(Box::new(links), Vec::new());
        app.open_settings();
        let mut state = boot(app, mpsc::unbounded().1, mpsc::unbounded().1).0;
        let read = ConfigEvent::Read {
            request: ConfigRequestId(1),
            outcome: Ok(ConfigSnapshot {
                path: "config.toml".into(),
                fingerprint: Fingerprint(5),
                values: no_values(),
                applied: Err(ConfigProblem {
                    at: ProblemAt::Hosts,
                    message: "no address".into(),
                }),
            }),
        };
        apply(&mut state, [Message::Config(Box::new(read))]);
        state.app.add_host();
        state.app.edit_host(0, HostPart::Name, "host".into());
        state
            .app
            .edit_host(0, HostPart::Address, "host.test".into());
        let code = partitur_core::TypedCode::new("ABCD-EFGH");
        state.app.type_host_code(0, code);
        state.app.pair_host(0);
        state.app.close_settings();

        let failed = HostEvent::PairingFailed {
            host: host("host"),
            reason: "the code is wrong".into(),
        };
        apply(&mut state, [Message::Host(Box::new(failed))]);

        let told = "host was not paired: the code is wrong";
        assert_eq!(state.error.as_deref(), Some(told));
    }

    #[test]
    fn a_config_event_reaches_the_app() {
        let port = ScriptedConfigFile::new();
        let mut app = app_with_config_port(&port);
        app.open_settings();
        let values = ConfigValues {
            worktree_path: Some("../{name}".into()),
            ..no_values()
        };
        let mut state = boot(app, mpsc::unbounded().1, mpsc::unbounded().1).0;
        assert_eq!(state.app.settings().unwrap().values(), None);

        apply(
            &mut state,
            [Message::Config(Box::new(ConfigEvent::Read {
                request: ConfigRequestId(1),
                outcome: Ok(ConfigSnapshot {
                    path: "config.toml".into(),
                    fingerprint: Fingerprint(5),
                    values: values.clone(),
                    applied: Err(ConfigProblem {
                        at: ProblemAt::Backends,
                        message: "no backend".into(),
                    }),
                }),
            }))],
        );

        assert_eq!(state.app.settings().unwrap().values(), Some(&values));
    }

    #[test]
    fn a_project_settings_event_reaches_the_app() {
        let mut plain = plain();
        let port = ScriptedProjectSettingsFile::new();
        plain
            .state
            .app
            .set_project_settings_file(Box::new(port.clone()));
        let project = plain
            .state
            .app
            .tree()
            .project_of(&plain.session)
            .unwrap()
            .clone();
        plain.state.app.open_settings();
        let request = port
            .calls()
            .into_iter()
            .find_map(|call| match call {
                ProjectSettingsCall::Read(request, read) if read == project => Some(request),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            plain
                .state
                .app
                .settings()
                .unwrap()
                .project(&project)
                .unwrap()
                .path(),
            None
        );

        apply(
            &mut plain.state,
            [Message::ProjectSettings(Box::new(
                ProjectSettingsEvent::Read {
                    request,
                    project: project.clone(),
                    path: "/work/.partitur/settings.toml".into(),
                    outcome: Ok(ProjectSnapshot {
                        project: project.clone(),
                        path: "/work/.partitur/settings.toml".into(),
                        fingerprint: Fingerprint(5),
                        values: ProjectValues::default(),
                        applied: Ok(ProjectSettings::default()),
                    }),
                },
            ))],
        );

        let page = plain
            .state
            .app
            .settings()
            .unwrap()
            .project(&project)
            .unwrap();
        assert_eq!(
            page.path(),
            Some(std::path::Path::new("/work/.partitur/settings.toml"))
        );
    }

    #[test]
    fn a_config_that_could_not_be_read_shows_in_the_error_bar_at_boot() {
        let port = ScriptedConfigFile::new();
        let mut app = app_with_config_port(&port);
        app.config_failed("failed to parse the config file");

        let state = boot(app, mpsc::unbounded().1, mpsc::unbounded().1).0;

        let error = state.error.unwrap();
        assert!(error.contains("failed to parse the config file"), "{error}");
        assert!(state.app.settings().is_some());
        assert_eq!(port.calls().len(), 1);
    }

    #[test]
    fn a_tick_starts_a_due_check() {
        let (mut state, clock) = state_with_clock();
        let updates = updating(&mut state, "0.6.0");
        apply(&mut state, [Message::Tick]);
        assert_eq!(updates.checks(), 0);

        clock.advance(60);
        apply(&mut state, [Message::Tick]);

        assert_eq!(updates.checks(), 1);
    }

    #[test]
    fn the_pill_appears_after_an_answer() {
        let mut state = state();
        let _updates = updating(&mut state, "0.6.0");
        assert!(!pill_shows(&state, "0.7.0"));

        found(&mut state, "0.7.0");

        assert!(pill_shows(&state, "0.7.0"));
    }

    #[test]
    fn clicking_the_pill_asks_to_open_the_release() {
        let mut state = state();
        let _updates = updating(&mut state, "0.6.0");
        found(&mut state, "0.7.0");
        let mut ui = wide(&state);
        ui.click(Id::new("update-open")).unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(messages, [Message::OpenUpdate]);

        apply(&mut state, messages);

        assert!(pill_shows(&state, "0.7.0"));
    }

    #[test]
    fn the_cross_dismisses_the_version() {
        let mut state = state();
        let _updates = updating(&mut state, "0.6.0");
        found(&mut state, "0.7.0");
        let mut ui = wide(&state);
        ui.click(Id::new("update-dismiss")).unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(messages, [Message::DismissUpdate]);

        apply(&mut state, messages);
        assert!(!pill_shows(&state, "0.7.0"));
        found(&mut state, "0.7.0");

        assert!(!pill_shows(&state, "0.7.0"));
    }

    #[test]
    fn a_failed_check_shows_nothing() {
        let mut state = state();
        let _updates = updating(&mut state, "0.6.0");

        apply(
            &mut state,
            [Message::Updates(UpdatesEvent::Failed("offline".into()))],
        );

        assert_eq!(state.error, None);
        assert!(state.app.update_notice().is_none());
        let mut ui = wide(&state);
        assert!(ui.find(Id::new("update-open")).is_err());
    }

    #[test]
    fn a_click_on_the_update_notification_keeps_the_pill() {
        let mut fixture = plain();
        let _updates = updating(&mut fixture.state, "0.6.0");
        found(&mut fixture.state, "0.7.0");
        let current = fixture.state.app.current_session();

        apply(
            &mut fixture.state,
            [Message::Notifier(NotifierEvent::Clicked {
                key: NoticeKey::Update,
                token: None,
            })],
        );

        assert_eq!(fixture.state.app.current_session(), current);
        assert!(pill_shows(&fixture.state, "0.7.0"));
        assert_eq!(fixture.state.error, None);
    }

    /// The bounds of the elements `ids` name, and of the one that reads `label`, in the toolbar
    /// of `state` laid out in a window `width` wide.
    fn bounds_at(state: &State, width: f32, ids: &[&'static str], label: &str) -> Vec<Rectangle> {
        let mut ui = at(state, width);
        let mut found: Vec<Rectangle> = ids
            .iter()
            .map(|id| ui.find(Id::new(id)).unwrap().bounds())
            .collect();
        found.push(ui.find(label).unwrap().bounds());
        found
    }

    #[test]
    fn the_tabs_stay_where_they_are_when_the_pill_shows() {
        for width in [1200.0, 960.0] {
            let mut state = framed();
            let _updates = updating(&mut state, "0.6.0");
            let without = bounds_at(&state, width, &[], "Session");

            found(&mut state, "0.7.0");
            let with = bounds_at(&state, width, &[], "Session");

            assert_eq!(with, without, "{width}");
        }
    }

    #[test]
    fn the_pill_names_the_release_in_full_where_there_is_room() {
        let mut state = framed();
        let _updates = updating(&mut state, "0.6.0");
        found(&mut state, "0.7.0");

        let mut ui = at(&state, 1200.0);

        assert_eq!(crate::test_support::shown(&mut ui, "0.7.0 is available"), 1);
    }

    /// The pixels of `state`'s window `width` wide with the pointer on the pill's label when
    /// `hover`, and the label's bounds. The simulator cannot find a tooltip's text, since an
    /// overlay is not searchable, so the test compares pictures.
    fn pill_picture(
        state: &State,
        width: f32,
        hover: bool,
    ) -> (::image::RgbaImage, iced::Rectangle) {
        let mut ui = at(state, width);
        let label = ui.find(Id::new("update-open")).unwrap().bounds();
        if hover {
            ui.point_at(label.center());
            ui.simulate([iced::Event::Mouse(iced::mouse::Event::CursorMoved {
                position: label.center(),
            })]);
        }
        let snapshot = ui
            .snapshot(&crate::theme::theme(iced::theme::Mode::Light))
            .unwrap();
        let dir = crate::test_support::temp_dir();
        assert!(snapshot.matches_image(dir.path().join("pill")).unwrap());
        let written = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .next()
            .unwrap();
        (::image::open(written.path()).unwrap().to_rgba8(), label)
    }

    #[test]
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "pixel positions of a window a few hundred pixels across"
    )]
    fn hovering_the_label_shows_the_tooltip_in_both_forms() {
        for width in [1200.0, 960.0] {
            let mut state = framed();
            let _updates = updating(&mut state, "0.6.0");
            found(&mut state, "0.7.0");

            let (rest, label) = pill_picture(&state, width, false);
            let (hovered, _) = pill_picture(&state, width, true);

            // The tooltip opens below the label, over the content under the toolbar's pill.
            let below = |picture: &::image::RgbaImage| {
                let (x, y) = (label.x * 2.0, (label.y + label.height + 2.0) * 2.0);
                ::image::imageops::crop_imm(picture, x as u32, y as u32, 120, 40)
                    .to_image()
                    .into_raw()
            };
            assert_ne!(below(&rest), below(&hovered), "{width}");
        }
    }

    #[test]
    fn a_narrow_window_shows_the_version_alone_and_can_still_dismiss() {
        let mut state = framed();
        let _updates = updating(&mut state, "0.6.0");
        found(&mut state, "0.7.0");

        let mut ui = at(&state, 960.0);
        assert_eq!(crate::test_support::shown(&mut ui, "0.7.0"), 1);
        assert_eq!(crate::test_support::shown(&mut ui, "0.7.0 is available"), 0);
        let jump = ui.find("Search sessions").unwrap().bounds();
        let dismiss = ui.find(Id::new("update-dismiss")).unwrap().bounds();
        assert!(dismiss.width > 0.0, "{dismiss:?}");
        assert!(dismiss.x + dismiss.width <= jump.x, "{dismiss:?} {jump:?}");
        ui.click(Id::new("update-open")).unwrap();
        ui.click(Id::new("update-dismiss")).unwrap();

        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [Message::OpenUpdate, Message::DismissUpdate]
        );
    }

    #[test]
    fn a_pill_wider_than_its_room_is_cut_before_the_search_button() {
        let ids = ["window-close", "window-minimize"];
        for width in [640.0, 1200.0] {
            let mut state = framed();
            let _updates = updating(&mut state, "0.6.0");
            let without = bounds_at(&state, width, &ids, "Search sessions");

            found(
                &mut state,
                "18446744073709551615.18446744073709551615.18446744073709551615",
            );
            let with = bounds_at(&state, width, &ids, "Search sessions");
            assert_eq!(with, without, "{width}");

            let mut ui = at(&state, width);
            let jump = ui.find("Search sessions").unwrap().bounds();
            let seen = ui
                .find(Id::new("update-open"))
                .ok()
                .and_then(|pill| pill.visible_bounds());
            assert!(
                seen.is_some() || width < 1000.0,
                "the pill shows at {width}"
            );
            if let Some(seen) = seen {
                assert!(seen.x + seen.width <= jump.x, "{width}: {seen:?} {jump:?}");
            }
        }
    }

    #[test]
    fn the_pill_leaves_the_window_buttons_in_a_narrow_window() {
        let mut state = framed();
        let _updates = updating(&mut state, "0.6.0");
        found(&mut state, "0.7.0");
        let mut ui = iced_test::Simulator::with_size(
            crate::settings(),
            iced::Size::new(640.0, 720.0),
            view(&state),
        );

        ui.click(Id::new("window-close")).unwrap();
        ui.click("Search sessions").unwrap();

        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [
                Message::Window(WindowAction::Close),
                Message::Jump(JumpMessage::Open)
            ]
        );
    }

    #[test]
    fn a_drawn_frame_exits_the_application() {
        let mut state = state();
        assert_eq!(update(&mut state, Message::FrameDrawn).units(), 1);
        assert_eq!(update(&mut state, Message::Tick).units(), 0);
    }

    #[test]
    fn a_tick_reads_the_time_again() {
        let mut state = state();
        let booted = state.now;
        assert!(booted > 0);
        state.now = 0;

        apply(&mut state, [Message::Tick]);

        assert!(state.now >= booted);
    }

    #[test]
    fn the_title_field_takes_only_enter_and_escape_on_the_projects_tab() {
        let mut fixture = orchestrated();
        let orchestrator = fixture.orchestrator.clone();
        fixture.state.tab = Tab::Projects;
        apply(
            &mut fixture.state,
            [Message::Projects(ProjectsMessage::StartRename(
                orchestrator.clone(),
            ))],
        );

        // Tab and the tree's keys wait until the field is closed.
        apply(
            &mut fixture.state,
            [
                Message::Key(BareKey::Tab),
                Message::Key(BareKey::BackTab),
                Message::Key(BareKey::ArrowDown),
                Message::Key(BareKey::A),
            ],
        );
        assert_eq!(fixture.state.tab, Tab::Projects);
        assert!(fixture.state.confirm.is_none());
        assert!(fixture.state.projects.renaming.is_some());

        // On another tab the keys do what they always do, and a change of tab closes the
        // field.
        fixture.state.tab = Tab::Session;
        apply(&mut fixture.state, [Message::Key(BareKey::Tab)]);
        assert_eq!(fixture.state.tab, Tab::Env);
        assert_eq!(fixture.state.projects.renaming, None);
    }

    #[test]
    fn the_toolbar_shows_four_tabs_and_projects_is_active_at_start() {
        let state = state();
        let mut ui = simulator(view(&state));

        for tab in ["Projects", "Session", "Spec", "Env"] {
            ui.find(tab).unwrap();
        }
        ui.find("No projects open").unwrap();
        assert_eq!(state.tab, Tab::Projects);
    }

    #[test]
    fn clicking_session_switches_the_active_tab() {
        let mut fixture = plain();
        fixture.state.tab = Tab::Projects;
        let mut ui = simulator(view(&fixture.state));

        ui.click("Session").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();

        assert_eq!(messages, [Message::SelectTab(Tab::Session)]);
        apply(&mut fixture.state, messages);
        assert_eq!(fixture.state.tab, Tab::Session);
    }

    #[test]
    fn session_and_env_are_disabled_without_a_session() {
        let mut state = state();
        let mut ui = simulator(view(&state));

        ui.click("Session").unwrap();
        ui.click("Env").unwrap();
        assert_eq!(ui.into_messages().count(), 0);
        apply(
            &mut state,
            [
                Message::SelectTab(Tab::Session),
                Message::SelectTab(Tab::Env),
            ],
        );
        assert_eq!(state.tab, Tab::Projects);
    }

    #[test]
    fn the_tab_key_stays_on_projects_without_a_session() {
        let mut state = state();

        apply(&mut state, [Message::Key(BareKey::Tab)]);

        assert_eq!(state.tab, Tab::Projects);
    }

    #[test]
    fn deleting_the_open_session_falls_back_to_projects() {
        let mut fixture = plain();
        apply(&mut fixture.state, [Message::SelectTab(Tab::Env)]);
        assert_eq!(fixture.state.tab, Tab::Env);

        let session = fixture.session.clone();
        fixture.state.app.delete(session, &[]).unwrap();
        apply(&mut fixture.state, [Message::Tick]);

        assert_eq!(fixture.state.app.current_session(), None);
        assert_eq!(fixture.state.tab, Tab::Projects);
    }

    /// Has the running turn of `session`, shown on the Session tab, leave something with
    /// every part of the state that keeps something per session: a widget reported as
    /// loading, a typed answer to a question, a picked design document and an image whose
    /// preview is asked for. Returns the question and the preview's file.
    fn remember_everything(state: &mut State, session: &SessionId) -> (QuestionId, PathBuf) {
        use partitur_core::{
            ModuleEvent, PartiturTool, Question, QuestionOption, SentAttachment,
            SuperpowersV7Event, ToolCallId, ToolKind, ToolStatus, WidgetSlot,
        };

        use crate::test_support::{deliver_tool, end_turn, feed};

        state.tab = Tab::Session;
        let report = |state: &mut State, record: TranscriptRecord| feed(state, session, record);
        // A widget the running turn reports as loading.
        report(
            state,
            TranscriptRecord::ToolCall {
                id: ToolCallId::new("w1"),
                title: "getJiraIssue".into(),
                kind: ToolKind::Other,
                status: ToolStatus::InProgress,
                content: Vec::new(),
                locations: Vec::new(),
                raw_input: None,
                call_result: None,
                widget: Some(WidgetSlot::Loading {
                    server: "atlassian".into(),
                    uri: "ui://jira/issue".into(),
                }),
            },
        );
        // A question with an answer typed into its `Other` field.
        deliver_tool(
            state,
            session.clone(),
            PartiturTool::AskUser(Question {
                text: "Which one?".into(),
                options: vec![
                    QuestionOption {
                        label: "This".into(),
                        description: None,
                    },
                    QuestionOption {
                        label: "That".into(),
                        description: None,
                    },
                ],
            }),
        );
        assert_eq!(state.error, None);
        let question = state.app.current_question().cloned().unwrap();
        apply(
            state,
            [Message::Session(SessionMessage::Question(
                question.clone(),
                question::QuestionMessage::EditOther("half".into()),
            ))],
        );
        // A design document the Spec tab reads and shows.
        for tool in [
            SuperpowersV7Event::StartSession {
                topic: "Endpoint".into(),
            },
            SuperpowersV7Event::StartBrainstorming,
            SuperpowersV7Event::RequestDesignApproval {
                path: "docs/design.md".into(),
            },
        ] {
            deliver_tool(state, session.clone(), ModuleEvent::from(tool));
        }
        apply(state, [Message::Flow(FlowMessage::Select("design".into()))]);
        end_turn(state, session);
        // An image the next prompt was sent with, whose preview is asked for.
        report(state, TranscriptRecord::UserText(String::new()));
        report(
            state,
            TranscriptRecord::UserAttachments(vec![SentAttachment::Image {
                name: "s.png".into(),
                copy: PathBuf::from("1-s.png"),
                preview: Some(PathBuf::from("1-s.png.preview.png")),
            }]),
        );
        let preview = state
            .app
            .attachment_dir(session)
            .unwrap()
            .join("1-s.png.preview.png");
        (question, preview)
    }

    #[test]
    fn deleting_a_session_clears_its_question_draft_and_spec_documents() {
        let root = tempfile::tempdir().unwrap();
        let mut fixture = plain();
        fixture.store.set_attachment_root(root.path());
        let session = fixture.session.clone();
        let state = &mut fixture.state;
        let (question, preview) = remember_everything(state, &session);

        assert!(
            state
                .session
                .question_drafts
                .contains_key(&(session.clone(), question.clone()))
        );
        assert!(state.flow.remembers(&session));
        assert!(state.session.previews.asked_for(&preview));
        assert!(state.widgets.remembers(&session));

        apply(
            state,
            [
                Message::Projects(ProjectsMessage::Delete(session.clone())),
                Message::Confirm(ConfirmMessage::Confirm),
            ],
        );
        assert_eq!(state.error, None);
        assert!(state.app.tree().projects[0].sessions.is_empty());

        assert!(state.session.question_drafts.is_empty());
        assert!(!state.flow.remembers(&session));
        assert!(!state.session.previews.asked_for(&preview));
        assert!(!state.widgets.remembers(&session));
        // A preview that finishes loading after its session went is not kept.
        apply(state, [Message::Preview(preview.clone(), None)]);
        assert!(!state.session.previews.asked_for(&preview));
    }

    #[test]
    fn the_toolbar_shows_the_wordmark() {
        let state = state();
        let mut ui = simulator(view(&state));

        ui.find("Partitur").unwrap();
    }

    fn framed() -> State {
        let mut state = state();
        state.chrome = chrome(Platform::Other);
        state
    }

    #[test]
    fn the_window_buttons_minimize_maximize_and_close() {
        for (id, action) in [
            ("window-minimize", WindowAction::Minimize),
            ("window-maximize", WindowAction::ToggleMaximize),
            ("window-close", WindowAction::Close),
        ] {
            let state = framed();
            let mut ui = simulator(view(&state));
            ui.click(Id::new(id)).unwrap();
            assert_eq!(
                ui.into_messages().collect::<Vec<_>>(),
                [Message::Window(action)],
                "{id}"
            );
        }
    }

    #[test]
    fn pressing_the_wordmark_presses_the_bar_without_dragging() {
        let state = framed();
        let mut ui = simulator(view(&state));
        ui.click("Partitur").unwrap();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [Message::BarPressed]
        );
    }

    #[test]
    fn the_pressed_bar_reports_a_move_and_the_release() {
        let mut state = framed();
        apply(&mut state, [Message::BarPressed]);
        let mut ui = simulator(view(&state));
        let wordmark = ui.find("Partitur").unwrap().bounds().center();
        let moved = Point::new(wordmark.x + 5.0, wordmark.y);
        ui.point_at(moved);
        let _ = ui.simulate([Event::Mouse(iced::mouse::Event::CursorMoved {
            position: moved,
        })]);
        let _ = ui.simulate(iced_test::simulator::click());
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [Message::BarMoved, Message::BarPressed, Message::BarReleased]
        );
    }

    #[test]
    fn the_first_move_while_the_bar_is_pressed_drags_the_window() {
        let mut state = framed();
        assert_eq!(update(&mut state, Message::BarMoved).units(), 0);
        assert_eq!(update(&mut state, Message::BarPressed).units(), 0);
        assert!(state.bar_pressed);
        assert_eq!(update(&mut state, Message::BarMoved).units(), 1);
        assert!(!state.bar_pressed);
        assert_eq!(update(&mut state, Message::BarMoved).units(), 0);
    }

    #[test]
    fn a_press_released_without_a_move_does_not_drag() {
        let mut state = framed();
        apply(&mut state, [Message::BarPressed, Message::BarReleased]);
        assert!(!state.bar_pressed);
        assert_eq!(update(&mut state, Message::BarMoved).units(), 0);
    }

    #[test]
    fn a_double_click_on_the_wordmark_maximizes_without_dragging() {
        let mut state = framed();
        let mut ui = simulator(view(&state));
        ui.click("Partitur").unwrap();
        ui.click("Partitur").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert!(
            messages.contains(&Message::Window(WindowAction::ToggleMaximize)),
            "{messages:?}"
        );
        assert!(
            !messages.iter().any(|message| matches!(
                message,
                Message::BarMoved | Message::Window(WindowAction::Drag)
            )),
            "{messages:?}"
        );

        // A double click whose release the bar never saw leaves it unpressed all the same.
        apply(
            &mut state,
            [
                Message::BarPressed,
                Message::Window(WindowAction::ToggleMaximize),
            ],
        );
        assert!(!state.bar_pressed);
    }

    #[test]
    fn pressing_a_tab_selects_it_without_dragging() {
        let mut fixture = plain();
        fixture.state.chrome = chrome(Platform::Other);
        let mut ui = simulator(view(&fixture.state));
        ui.click("Session").unwrap();
        ui.click("Session").unwrap(); // a double click
        let messages: Vec<Message> = ui.into_messages().collect();
        assert!(!messages.is_empty());
        assert!(
            messages
                .iter()
                .all(|m| *m == Message::SelectTab(Tab::Session)),
            "{messages:?}"
        );
    }

    #[test]
    fn the_window_buttons_work_while_the_search_panel_or_a_sheet_is_open() {
        let mut fixture = plain();
        fixture.state.chrome = chrome(Platform::Other);
        fixture.state.jump = Some(JumpState::default());
        let mut ui = simulator(view(&fixture.state));
        ui.click(Id::new("window-close")).unwrap();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [Message::Window(WindowAction::Close)]
        );

        fixture.state.jump = None;
        let project = fixture.state.app.tree().projects[0].id.clone();
        fixture
            .state
            .app
            .prepare_session(project, partitur_core::Scope::Project)
            .unwrap();
        assert!(fixture.state.app.draft().is_some());
        let mut ui = simulator(view(&fixture.state));
        ui.click(Id::new("window-close")).unwrap();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [Message::Window(WindowAction::Close)]
        );
    }

    #[test]
    fn what_follows_a_message_goes_by_its_kind() {
        let follows = |message| {
            let Follows { watched, streaming } = Follows::of(&message);
            (watched, streaming)
        };
        // The user's own messages are watched and followed up.
        assert_eq!(follows(Message::Tick), (true, false));
        assert_eq!(follows(Message::SelectTab(Tab::Projects)), (true, false));
        // A widget message never changes the sessions.
        assert_eq!(
            follows(Message::WidgetView(
                ViewId(1),
                WidgetViewMessage::Visible(true)
            )),
            (false, false)
        );
        // Pointer input over a widget arrives many times a second.
        assert_eq!(
            follows(Message::WidgetView(
                ViewId(1),
                WidgetViewMessage::Input(partitur_widget_host::WidgetInput::Leave)
            )),
            (false, true)
        );
    }

    #[test]
    fn the_tabs_and_the_search_button_do_nothing_while_the_search_panel_is_open() {
        let mut fixture = plain();
        fixture.state.chrome = chrome(Platform::Other);
        fixture.state.tab = Tab::Projects;
        fixture.state.jump = Some(JumpState::default());
        let mut ui = simulator(view(&fixture.state));
        ui.click("Session").unwrap();
        ui.click("Search sessions").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(messages, []);
    }

    #[test]
    fn the_tab_key_cycles_through_the_tabs() {
        // The fixture keeps the project folder alive while its state is used.
        let fixture = plain();
        let mut state = fixture.state;
        state.tab = Tab::Projects;
        let tab = |modifiers| keyboard::Event::KeyPressed {
            key: Key::Named(key::Named::Tab),
            modified_key: Key::Named(key::Named::Tab),
            physical_key: key::Physical::Code(key::Code::Tab),
            location: keyboard::Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        };

        assert_eq!(
            shortcut(tab(Modifiers::empty())),
            Some(Message::Key(BareKey::Tab))
        );
        assert_eq!(shortcut(tab(Modifiers::ALT)), None);
        assert_eq!(shortcut(tab(Modifiers::COMMAND)), None);

        let mut visited = Vec::new();
        for _ in 0..3 {
            apply(&mut state, [Message::Key(BareKey::Tab)]);
            visited.push(state.tab);
        }
        assert_eq!(visited, [Tab::Session, Tab::Env, Tab::Projects]);
    }

    #[test]
    fn shift_and_tab_cycle_back_through_the_tabs() {
        // The fixture keeps the project folder alive while its state is used.
        let fixture = plain();
        let mut state = fixture.state;
        state.tab = Tab::Projects;
        let tab = |modifiers| keyboard::Event::KeyPressed {
            key: Key::Named(key::Named::Tab),
            modified_key: Key::Named(key::Named::Tab),
            physical_key: key::Physical::Code(key::Code::Tab),
            location: keyboard::Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        };

        assert_eq!(
            shortcut(tab(Modifiers::SHIFT)),
            Some(Message::Key(BareKey::BackTab))
        );
        assert_eq!(shortcut(tab(Modifiers::SHIFT | Modifiers::CTRL)), None);
        assert_eq!(shortcut(tab(Modifiers::SHIFT | Modifiers::ALT)), None);

        let mut visited = Vec::new();
        for _ in 0..3 {
            apply(&mut state, [Message::Key(BareKey::BackTab)]);
            visited.push(state.tab);
        }
        assert_eq!(visited, [Tab::Env, Tab::Session, Tab::Projects]);
    }

    #[test]
    fn the_bare_keys_are_reported_as_they_are() {
        let named = |named: key::Named, modifiers| keyboard::Event::KeyPressed {
            key: Key::Named(named),
            modified_key: Key::Named(named),
            physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
            location: keyboard::Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        };
        let letter = |character: &str, modifiers| keyboard::Event::KeyPressed {
            key: Key::Character(character.into()),
            modified_key: Key::Character(character.into()),
            physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
            location: keyboard::Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        };
        let bare = |key| Some(Message::Key(key));

        assert_eq!(
            shortcut(named(key::Named::ArrowDown, Modifiers::empty())),
            bare(BareKey::ArrowDown)
        );
        assert_eq!(
            shortcut(named(key::Named::ArrowUp, Modifiers::empty())),
            bare(BareKey::ArrowUp)
        );
        assert_eq!(
            shortcut(named(key::Named::Enter, Modifiers::empty())),
            bare(BareKey::Enter)
        );
        assert_eq!(
            shortcut(named(key::Named::Escape, Modifiers::empty())),
            bare(BareKey::Escape)
        );
        assert_eq!(
            shortcut(named(key::Named::F2, Modifiers::empty())),
            bare(BareKey::F2)
        );
        assert_eq!(shortcut(letter("n", Modifiers::empty())), bare(BareKey::N));
        // Caps Lock types the capital without a modifier.
        assert_eq!(shortcut(letter("N", Modifiers::empty())), bare(BareKey::N));
        assert_eq!(shortcut(letter("a", Modifiers::empty())), bare(BareKey::A));
        assert_eq!(shortcut(letter("A", Modifiers::empty())), bare(BareKey::A));
        assert_eq!(shortcut(letter("a", Modifiers::COMMAND)), None);
        assert_eq!(shortcut(letter("d", Modifiers::empty())), bare(BareKey::D));
        assert_eq!(shortcut(letter("D", Modifiers::empty())), bare(BareKey::D));
        assert_eq!(shortcut(letter("d", Modifiers::COMMAND)), None);
        assert_eq!(shortcut(letter("D", Modifiers::SHIFT)), None);

        assert_eq!(
            shortcut(named(key::Named::ArrowDown, Modifiers::SHIFT)),
            None
        );
        assert_eq!(shortcut(named(key::Named::Enter, Modifiers::COMMAND)), None);
        assert_eq!(shortcut(letter("N", Modifiers::SHIFT)), None);
        assert_eq!(shortcut(letter("n", Modifiers::COMMAND)), None);
        assert_eq!(shortcut(letter("m", Modifiers::empty())), None);
        assert_eq!(
            shortcut(named(key::Named::ArrowLeft, Modifiers::empty())),
            None
        );
        assert_eq!(shortcut(named(key::Named::Escape, Modifiers::SHIFT)), None);
    }

    #[test]
    fn a_held_enter_counts_once_and_a_held_arrow_keeps_moving() {
        let held = |named: key::Named| keyboard::Event::KeyPressed {
            key: Key::Named(named),
            modified_key: Key::Named(named),
            physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
            location: keyboard::Location::Standard,
            modifiers: Modifiers::empty(),
            text: None,
            repeat: true,
        };

        assert_eq!(shortcut(held(key::Named::Enter)), None);
        assert_eq!(
            shortcut(held(key::Named::ArrowDown)),
            Some(Message::Key(BareKey::ArrowDown))
        );
        assert_eq!(
            shortcut(held(key::Named::Tab)),
            Some(Message::Key(BareKey::Tab))
        );
    }

    #[test]
    fn g_is_ignored_while_a_text_input_has_it() {
        let g = Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Character("g".into()),
            modified_key: Key::Character("g".into()),
            physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
            location: keyboard::Location::Standard,
            modifiers: Modifiers::empty(),
            text: None,
            repeat: false,
        });
        let window = window::Id::unique();

        assert_eq!(
            key_message(g.clone(), event::Status::Captured, window),
            None
        );
        assert_eq!(
            key_message(g, event::Status::Ignored, window),
            Some(Message::Key(BareKey::G))
        );
    }

    #[test]
    fn ctrl_f_opens_the_panel_and_ctrl_k_does_nothing() {
        let press = |character: &str, code, modifiers| keyboard::Event::KeyPressed {
            key: Key::Character(character.into()),
            modified_key: Key::Character(character.into()),
            physical_key: key::Physical::Code(code),
            location: keyboard::Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        };
        let open = Some(Message::Jump(JumpMessage::Open));

        assert_eq!(
            shortcut(press("f", key::Code::KeyF, Modifiers::COMMAND)),
            open
        );
        assert_eq!(
            shortcut(press("F", key::Code::KeyF, Modifiers::COMMAND)),
            open
        );
        // A layout of another script types its own letter on the key.
        assert_eq!(
            shortcut(press("а", key::Code::KeyF, Modifiers::COMMAND)),
            open
        );
        assert_eq!(
            shortcut(press("f", key::Code::KeyF, Modifiers::empty())),
            None
        );
        assert_eq!(shortcut(press("f", key::Code::KeyF, Modifiers::ALT)), None);
        assert_eq!(
            shortcut(press("k", key::Code::KeyK, Modifiers::COMMAND)),
            None
        );
        assert_eq!(
            shortcut(press("j", key::Code::KeyJ, Modifiers::COMMAND)),
            None
        );
    }

    #[test]
    fn a_key_a_widget_took_is_no_shortcut_except_escape() {
        let named = |named: key::Named| {
            Event::Keyboard(keyboard::Event::KeyPressed {
                key: Key::Named(named),
                modified_key: Key::Named(named),
                physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
                location: keyboard::Location::Standard,
                modifiers: Modifiers::empty(),
                text: None,
                repeat: false,
            })
        };
        let window = window::Id::unique();
        let (ignored, captured) = (event::Status::Ignored, event::Status::Captured);

        assert_eq!(
            key_message(named(key::Named::Enter), ignored, window),
            Some(Message::Key(BareKey::Enter))
        );
        assert_eq!(
            key_message(named(key::Named::Enter), captured, window),
            None
        );
        // A focused text field takes Escape for itself, and the search panel still closes,
        // but a turn is not stopped by it.
        assert_eq!(
            key_message(named(key::Named::Escape), captured, window),
            Some(Message::FieldEscape)
        );
        assert_eq!(
            key_message(named(key::Named::Escape), ignored, window),
            Some(Message::Key(BareKey::Escape))
        );
        assert_eq!(
            key_message(named(key::Named::ArrowLeft), ignored, window),
            None
        );
        let moved = Event::Mouse(iced::mouse::Event::CursorLeft);
        assert_eq!(key_message(moved, ignored, window), None);
    }

    #[test]
    fn escape_without_the_search_panel_changes_nothing() {
        let mut state = state();

        apply(&mut state, [Message::Key(BareKey::Escape)]);

        assert_eq!(state.tab, Tab::Projects);
        assert_eq!(state.jump, None);
        assert_eq!(state.error, None);
    }

    #[test]
    fn alt_and_the_arrows_ask_for_the_neighbouring_session() {
        let named = |named: key::Named, modifiers| keyboard::Event::KeyPressed {
            key: Key::Named(named),
            modified_key: Key::Named(named),
            physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
            location: keyboard::Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        };

        assert_eq!(
            shortcut(named(key::Named::ArrowUp, Modifiers::ALT)),
            Some(Message::NeighbourSession(Neighbour::Previous))
        );
        assert_eq!(
            shortcut(named(key::Named::ArrowDown, Modifiers::ALT)),
            Some(Message::NeighbourSession(Neighbour::Next))
        );
        assert_eq!(
            shortcut(named(
                key::Named::ArrowDown,
                Modifiers::ALT | Modifiers::SHIFT
            )),
            None
        );
        assert_eq!(shortcut(named(key::Named::ArrowLeft, Modifiers::ALT)), None);
    }

    #[test]
    fn the_prompt_is_due_the_focus_when_the_session_tab_or_its_session_changes() {
        let (a, b) = (SessionId::new(), SessionId::new());
        let due = |before: (Tab, Option<&SessionId>, bool),
                   after: (Tab, Option<&SessionId>, bool)| {
            prompt_focus_due(
                &(before.0, before.1.cloned(), before.2),
                &(after.0, after.1.cloned(), after.2),
            )
        };
        assert!(due(
            (Tab::Projects, Some(&a), false),
            (Tab::Session, Some(&a), true)
        ));
        assert!(due(
            (Tab::Session, Some(&a), true),
            (Tab::Session, Some(&b), true)
        ));
        assert!(due((Tab::Env, None, false), (Tab::Session, Some(&b), true)));
        // The history of the shown session has just loaded.
        assert!(due(
            (Tab::Session, Some(&a), false),
            (Tab::Session, Some(&a), true)
        ));
        assert!(!due(
            (Tab::Session, Some(&a), true),
            (Tab::Session, Some(&a), true)
        ));
        assert!(!due(
            (Tab::Projects, Some(&a), false),
            (Tab::Session, Some(&a), false)
        ));
        assert!(!due(
            (Tab::Session, Some(&a), true),
            (Tab::Env, Some(&a), false)
        ));
        assert!(!due(
            (Tab::Session, Some(&b), true),
            (Tab::Projects, Some(&b), false)
        ));
        assert!(!due(
            (Tab::Projects, None, false),
            (Tab::Session, None, false)
        ));
    }

    #[test]
    fn selecting_a_session_hands_the_prompt_the_focus() {
        let mut fixture = plain();
        fixture.state.tab = Tab::Projects;
        let session = fixture.session.clone();
        let unfocused = update(&mut fixture.state, Message::SelectTab(Tab::Projects)).units();

        let task = update(&mut fixture.state, Message::SelectSession(session));

        assert_eq!(fixture.state.tab, Tab::Session);
        assert_eq!(task.units(), unfocused + 1, "the prompt box gets the focus");
    }

    #[test]
    fn switching_to_the_session_tab_hands_the_prompt_the_focus() {
        let mut fixture = plain();
        fixture.state.tab = Tab::Env;
        let unfocused = update(&mut fixture.state, Message::SelectTab(Tab::Env)).units();

        let task = update(&mut fixture.state, Message::SelectTab(Tab::Session));

        assert_eq!(task.units(), unfocused + 1, "the prompt box gets the focus");
        let again = update(&mut fixture.state, Message::SelectTab(Tab::Session));
        assert_eq!(again.units(), unfocused, "already shown: no focus again");
    }

    #[test]
    fn a_session_that_waits_for_a_bare_key_keeps_the_focus_where_it_is() {
        let mut fixture = plain();
        fixture.state.tab = Tab::Env;
        let unfocused = update(&mut fixture.state, Message::SelectTab(Tab::Env)).units();
        let session = fixture.session.clone();
        crate::test_support::end_at_the_design(&mut fixture.state, &session);
        assert!(session_view::takes_bare_keys(&fixture.state));

        let task = update(&mut fixture.state, Message::SelectTab(Tab::Session));

        assert_eq!(task.units(), unfocused, "Enter keeps approving the gate");
    }

    #[test]
    fn a_session_with_an_open_question_gate_or_split_keeps_the_bare_keys() {
        let mut fixture = plain();
        assert!(!session_view::takes_bare_keys(&fixture.state));

        let question = partitur_core::Question {
            text: "Merge or PR?".into(),
            options: ["Merge", "PR"]
                .into_iter()
                .map(|label| partitur_core::QuestionOption {
                    label: label.into(),
                    description: None,
                })
                .collect(),
        };
        crate::test_support::deliver_tool(
            &mut fixture.state,
            fixture.session.clone(),
            PartiturTool::AskUser(question),
        );
        assert!(session_view::takes_bare_keys(&fixture.state), "question");

        let mut fixture = plain();
        let session = fixture.session.clone();
        crate::test_support::end_at_the_design(&mut fixture.state, &session);
        assert!(session_view::takes_bare_keys(&fixture.state), "gate");

        let mut fixture = orchestrated();
        let orchestrator = fixture.orchestrator.clone();
        apply(
            &mut fixture.state,
            [Message::SelectSession(orchestrator.clone())],
        );
        assert!(!session_view::takes_bare_keys(&fixture.state));
        crate::test_support::feed(
            &mut fixture.state,
            &orchestrator,
            TranscriptRecord::ChildrenProposed {
                id: partitur_core::ProposalId::new(),
                children: vec![ProposedChild {
                    suggested: partitur_core::Suggested::default(),
                    repository: RepositoryId::try_from("web").unwrap(),
                    prompt: "Add the page".into(),
                    title: "Web page".into(),
                    title_source: partitur_core::TitleSource::Given,
                    base: None,
                }],
            },
        );
        assert!(session_view::takes_bare_keys(&fixture.state), "split");
    }

    /// How many cancels `backend` was asked for.
    fn cancels(backend: &RecordingBackend) -> usize {
        backend
            .calls()
            .iter()
            .filter(|call| matches!(call, Call::Cancel { .. }))
            .count()
    }

    #[test]
    fn escape_stops_the_running_turn_on_the_session_and_env_tabs() {
        for tab in [Tab::Session, Tab::Env] {
            let mut fixture = plain();
            fixture.state.tab = tab;

            apply(&mut fixture.state, [Message::Key(BareKey::Escape)]);

            assert_eq!(cancels(&fixture.backend), 1, "{tab:?}");
            assert_eq!(fixture.state.error, None);
            assert_eq!(fixture.state.tab, tab);
        }
    }

    #[test]
    fn escape_stops_the_running_turn_on_the_spec_tab() {
        let mut fixture = plain();
        let session = fixture.session.clone();
        crate::test_support::end_at_the_design(&mut fixture.state, &session);
        fixture.state.app.submit_prompt("Go on").unwrap();
        assert!(fixture.state.app.session_view().unwrap().running());
        fixture.state.tab = Tab::Spec;

        apply(&mut fixture.state, [Message::Key(BareKey::Escape)]);

        assert_eq!(cancels(&fixture.backend), 1);
        assert_eq!(fixture.state.error, None);
    }

    #[test]
    fn escape_closes_the_review_tabs_menu_before_it_stops_the_turn() {
        let mut fixture = crate::test_support::reviewed();
        fixture.state.app.submit_prompt("Go on").unwrap();
        crate::test_support::settle_files(&mut fixture.state, &fixture.files);
        assert!(fixture.state.app.session_view().unwrap().running());
        apply(&mut fixture.state, [Message::SelectTab(Tab::Review)]);
        assert_eq!(fixture.state.tab, Tab::Review);
        apply(
            &mut fixture.state,
            [Message::Review(ReviewMessage::Menu(
                review_view::Menu::Commits,
            ))],
        );
        let before = cancels(&fixture.backend);

        apply(&mut fixture.state, [Message::Key(BareKey::Escape)]);
        assert_eq!(cancels(&fixture.backend), before, "the menu takes Escape");

        apply(&mut fixture.state, [Message::Key(BareKey::Escape)]);
        assert_eq!(cancels(&fixture.backend), before + 1);
    }

    #[test]
    fn escape_that_a_field_took_does_not_stop_the_turn() {
        let mut fixture = plain();
        fixture.state.tab = Tab::Session;

        apply(&mut fixture.state, [Message::FieldEscape]);

        assert_eq!(cancels(&fixture.backend), 0);
    }

    #[test]
    fn escape_that_a_field_took_still_closes_what_is_open() {
        let mut fixture = plain();
        fixture.state.tab = Tab::Session;
        apply(&mut fixture.state, [Message::Jump(JumpMessage::Open)]);

        apply(&mut fixture.state, [Message::FieldEscape]);

        assert!(fixture.state.jump.is_none());
        assert_eq!(cancels(&fixture.backend), 0);
    }

    #[test]
    fn escape_with_a_picker_open_does_not_stop_the_turn() {
        let mut fixture = plain();
        fixture.state.tab = Tab::Session;
        apply(&mut fixture.state, [Message::Picker(true)]);

        apply(&mut fixture.state, [Message::Key(BareKey::Escape)]);
        assert_eq!(cancels(&fixture.backend), 0);

        apply(
            &mut fixture.state,
            [Message::Picker(false), Message::Key(BareKey::Escape)],
        );
        assert_eq!(cancels(&fixture.backend), 1);
    }

    #[test]
    fn path_checks_coming_back_keep_the_picker_open() {
        let mut fixture = plain();
        fixture.state.tab = Tab::Session;
        let session = fixture.state.app.current_session().unwrap();
        crate::test_support::feed(
            &mut fixture.state,
            &session,
            partitur_core::TranscriptRecord::AgentText("edit src/a.rs now".into()),
        );
        apply(&mut fixture.state, [Message::Picker(true)]);
        assert!(fixture.files.waiting() > 0);

        // The files port answers on its own, not from a pick, so an open menu stays open.
        crate::test_support::settle_files(&mut fixture.state, &fixture.files);

        assert!(fixture.state.session.picker_open);
        apply(&mut fixture.state, [Message::Key(BareKey::Escape)]);
        assert_eq!(cancels(&fixture.backend), 0);
    }

    #[test]
    fn a_pick_closes_the_pickers_menu_for_escape_too() {
        let mut fixture = plain();
        fixture.state.tab = Tab::Session;
        // A pick closes the menu without a word of its own.
        apply(
            &mut fixture.state,
            [
                Message::Picker(true),
                Message::Session(SessionMessage::SetBackend(crate::test_support::backend_id(
                    "claude",
                ))),
            ],
        );

        apply(&mut fixture.state, [Message::Key(BareKey::Escape)]);

        assert_eq!(cancels(&fixture.backend), 1);
    }

    #[test]
    fn a_picker_left_open_by_a_change_of_tab_no_longer_holds_escape() {
        let mut fixture = plain();
        fixture.state.tab = Tab::Session;
        apply(
            &mut fixture.state,
            [Message::Picker(true), Message::SelectTab(Tab::Env)],
        );

        apply(&mut fixture.state, [Message::Key(BareKey::Escape)]);

        assert_eq!(cancels(&fixture.backend), 1);
    }

    #[test]
    fn the_prompt_waits_for_the_focus_until_the_history_has_loaded() {
        let (mut state, orchestrator, store) = booted_with_a_split();
        state.tab = Tab::Projects;
        let before = shown(&state);

        apply(&mut state, [Message::SelectSession(orchestrator)]);
        let loading = shown(&state);
        assert_eq!(state.tab, Tab::Session);
        assert!(!loading.2, "the history is still loading");
        assert!(!prompt_focus_due(&before, &loading));

        crate::test_support::settle_store(&mut state, &store);
        assert!(shown(&state).2);
        assert!(
            session_view::takes_bare_keys(&state),
            "the split waits for Enter"
        );
    }

    /// An orchestrator with an undecided split, loaded again from its store and booted: the
    /// booted state, the orchestrator and the store, whose loads have not been answered.
    fn booted_with_a_split() -> (State, SessionId, MemoryStore) {
        let mut orchestrated = orchestrated();
        let orchestrator = orchestrated.orchestrator.clone();
        crate::test_support::feed(
            &mut orchestrated.state,
            &orchestrator,
            TranscriptRecord::ChildrenProposed {
                id: partitur_core::ProposalId::new(),
                children: vec![ProposedChild {
                    suggested: partitur_core::Suggested::default(),
                    repository: RepositoryId::try_from("web").unwrap(),
                    prompt: "Add the page".into(),
                    title: "Web page".into(),
                    title_source: partitur_core::TitleSource::Given,
                    base: None,
                }],
            },
        );
        crate::test_support::end_turn(&mut orchestrated.state, &orchestrator);
        let store = orchestrated.store.clone();
        drop(orchestrated);
        let (backends, default) = single_claude();
        let files =
            partitur_core::testing::MemoryFiles::on_disk().with_settings_from(store.clone());
        let app = App::load(
            Box::new(RecordingBackend::default()),
            Box::new(store.clone()),
            Box::new(store.clone()),
            Box::new(MemoryGit::new()),
            Box::new(files),
            backends,
            default,
            GlobalSettings::default(),
            Box::new(FixedClock::default()),
        )
        .unwrap();
        let state = boot(app, mpsc::unbounded().1, mpsc::unbounded().1).0;
        (state, orchestrator, store)
    }

    #[test]
    fn escape_on_an_idle_session_does_nothing() {
        let mut fixture = plain();
        let session = fixture.session.clone();
        crate::test_support::end_turn(&mut fixture.state, &session);
        fixture.state.tab = Tab::Session;
        let calls = fixture.backend.calls().len();

        apply(&mut fixture.state, [Message::Key(BareKey::Escape)]);

        assert_eq!(fixture.backend.calls().len(), calls);
        assert_eq!(fixture.state.error, None);
    }

    #[test]
    fn escape_on_the_projects_tab_does_not_stop_the_turn() {
        let mut fixture = plain();
        fixture.state.tab = Tab::Projects;

        apply(&mut fixture.state, [Message::Key(BareKey::Escape)]);

        assert_eq!(cancels(&fixture.backend), 0);
    }

    #[test]
    fn escape_closes_what_is_open_before_it_stops_a_turn() {
        // The search panel.
        let mut fixture = plain();
        fixture.state.tab = Tab::Session;
        apply(&mut fixture.state, [Message::Jump(JumpMessage::Open)]);
        assert!(fixture.state.jump.is_some());
        apply(&mut fixture.state, [Message::Key(BareKey::Escape)]);
        assert!(fixture.state.jump.is_none());
        assert_eq!(cancels(&fixture.backend), 0, "search panel");

        // The title field.
        let mut fixture = plain();
        fixture.state.tab = Tab::Projects;
        let session = fixture.session.clone();
        apply(
            &mut fixture.state,
            [Message::Projects(ProjectsMessage::StartRename(session))],
        );
        apply(&mut fixture.state, [Message::Key(BareKey::Escape)]);
        assert_eq!(fixture.state.projects.renaming, None);
        assert_eq!(cancels(&fixture.backend), 0, "title field");

        // A question asked while the turn runs.
        let mut fixture = plain();
        fixture.state.tab = Tab::Session;
        let question = partitur_core::Question {
            text: "Merge or PR?".into(),
            options: ["Merge", "PR"]
                .into_iter()
                .map(|label| partitur_core::QuestionOption {
                    label: label.into(),
                    description: None,
                })
                .collect(),
        };
        crate::test_support::deliver_tool(
            &mut fixture.state,
            fixture.session.clone(),
            PartiturTool::AskUser(question),
        );
        assert!(fixture.state.app.current_question().is_some());
        apply(&mut fixture.state, [Message::Key(BareKey::Escape)]);
        assert!(fixture.state.app.current_question().is_none());
        assert_eq!(cancels(&fixture.backend), 0, "question");
        assert!(fixture.state.app.session_view().unwrap().running());
    }

    #[test]
    fn the_desktop_preference_picks_the_theme() {
        let mut state = state();
        assert_eq!(state.mode, Mode::None);

        apply(&mut state, [Message::SystemTheme(Mode::Light)]);

        assert_eq!(state.mode, Mode::Light);
    }

    #[test]
    fn a_git_answer_nothing_waits_for_shows_no_error() {
        let mut state = state();
        let answer = GitEvent::Ran {
            request: GitRequestId(9),
            done: 0,
            result: Ok(()),
        };

        apply(&mut state, [Message::Git(answer)]);

        assert_eq!(state.error, None);
    }

    #[test]
    fn a_failed_backend_event_shows_a_dismissible_error_bar() {
        let mut state = state();
        let unknown = BackendEvent::Update {
            session: SessionId::new(),
            update: AgentUpdate::Notice("hello".into()),
        };

        apply(&mut state, [Message::Backend(unknown)]);
        let error = state.error.clone().unwrap();
        let mut ui = simulator(view(&state));
        ui.find(error.as_str()).unwrap();
        ui.click("dismiss").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();

        assert_eq!(messages, [Message::DismissError]);
        apply(&mut state, messages);
        let mut ui = simulator(view(&state));
        assert!(ui.find(error.as_str()).is_err());
    }

    #[test]
    fn a_tool_call_message_reaches_the_core() {
        let mut fixture = orchestrated();
        let reply = RecordingReply::new();
        let call = ToolCall {
            session: fixture.orchestrator.clone(),
            tool: OrchestratorTool::ProposeChildren(vec![ProposedChild {
                suggested: partitur_core::Suggested::default(),
                repository: RepositoryId::try_from("web").unwrap(),
                prompt: "Add the page".into(),
                title: "Web page".into(),
                title_source: partitur_core::TitleSource::Given,
                base: None,
            }])
            .into(),
            reply: reply.clone(),
        };

        apply(&mut fixture.state, [Message::Tool(call)]);

        assert_eq!(reply.answers(), [Ok(PROPOSAL_RECORDED.to_owned())]);
        assert_eq!(fixture.state.error, None);
        assert!(
            fixture
                .state
                .session
                .proposals
                .keys()
                .any(|(session, _)| *session == fixture.orchestrator)
        );
    }

    #[test]
    fn a_drawing_tool_call_opens_the_viewer() {
        let svg = "<svg xmlns='http://www.w3.org/2000/svg' width='4' height='2'/>";
        let call = |session: &SessionId| ToolCall {
            session: session.clone(),
            tool: PartiturTool::Show(Drawing {
                kind: DrawingKind::Svg,
                markup: svg.into(),
            }),
            reply: RecordingReply::new(),
        };

        let mut fixture = orchestrated();
        let other = fixture.child.clone();
        let _task = update(&mut fixture.state, Message::Tool(call(&other)));
        assert!(fixture.state.viewer.is_none());

        let current = fixture.orchestrator.clone();
        let _task = update(&mut fixture.state, Message::Tool(call(&current)));
        assert!(matches!(
            &fixture.state.viewer,
            Some(Viewer::Loading(Shown::Svg(markup))) if &**markup == svg
        ));
    }

    #[test]
    fn a_shown_image_opens_the_viewer_once_it_is_kept() {
        let mut fixture = orchestrated();
        let shot = if cfg!(windows) {
            "C:/work/shot.png"
        } else {
            "/work/shot.png"
        };
        fixture.files.add_file(shot, "pixels");
        let session = fixture.orchestrator.clone();
        let dir = fixture.state.app.attachment_dir(&session).unwrap();
        let call = ToolCall {
            session,
            tool: PartiturTool::ShowImage { path: shot.into() },
            reply: RecordingReply::new(),
        };

        let _task = update(&mut fixture.state, Message::Tool(call));
        assert!(fixture.state.viewer.is_none());

        crate::test_support::settle_files(&mut fixture.state, &fixture.files);
        assert!(matches!(
            &fixture.state.viewer,
            Some(Viewer::Loading(Shown::Image(path))) if *path == dir.join("1-shot.png")
        ));
    }

    /// Lets the agent of `session` show a drawing of `kind`: it reports its tool call, and the
    /// call arrives.
    fn draw(state: &mut State, session: &SessionId, kind: DrawingKind, markup: &str) {
        let input = serde_json::json!({ kind.argument(): markup });
        crate::test_support::feed(
            state,
            session,
            partitur_core::TranscriptRecord::ToolCall {
                id: partitur_core::ToolCallId::new(markup),
                title: format!("mcp__partitur__{}", kind.tool()),
                kind: partitur_core::ToolKind::Other,
                status: partitur_core::ToolStatus::Completed,
                content: Vec::new(),
                locations: Vec::new(),
                raw_input: Some(input.to_string()),
                call_result: None,
                widget: None,
            },
        );
        let call = ToolCall {
            session: session.clone(),
            tool: PartiturTool::Show(Drawing {
                kind,
                markup: markup.into(),
            }),
            reply: RecordingReply::new(),
        };
        let _task = update(state, Message::Tool(call));
    }

    /// Whether the viewer opened on the SVG `markup`.
    fn shows_svg(state: &State, markup: &str) -> bool {
        matches!(&state.viewer, Some(Viewer::Loading(Shown::Svg(shown))) if &**shown == markup)
    }

    /// The click on the desktop notification of `session`.
    fn notification_of(session: &SessionId) -> Message {
        Message::Notifier(NotifierEvent::Clicked {
            key: NoticeKey::Session(session.clone()),
            token: None,
        })
    }

    #[test]
    fn opening_a_session_opens_what_it_kept() {
        let mut fixture = orchestrated();
        let child = fixture.child.clone();
        draw(&mut fixture.state, &child, DrawingKind::Svg, "<svg/>");
        assert!(fixture.state.viewer.is_none());

        apply(&mut fixture.state, [Message::SelectSession(child)]);

        assert!(shows_svg(&fixture.state, "<svg/>"));
    }

    #[test]
    fn what_a_session_kept_opens_once_its_history_arrived() {
        let mut fixture = orchestrated();
        let child = fixture.child.clone();
        draw(&mut fixture.state, &child, DrawingKind::Svg, "<svg/>");
        crate::test_support::restart(&mut fixture);

        apply(&mut fixture.state, [Message::SelectSession(child)]);
        assert!(fixture.state.viewer.is_none());

        crate::test_support::settle_store(&mut fixture.state, &fixture.store);
        assert!(shows_svg(&fixture.state, "<svg/>"));
    }

    #[test]
    fn a_notification_click_opens_what_the_session_kept() {
        let mut fixture = orchestrated();
        let child = fixture.child.clone();
        draw(&mut fixture.state, &child, DrawingKind::Svg, "<svg/>");

        apply(&mut fixture.state, [notification_of(&child)]);

        assert!(shows_svg(&fixture.state, "<svg/>"));
    }

    #[test]
    fn a_seen_popup_stays_closed() {
        let mut fixture = orchestrated();
        let (orchestrator, child) = (fixture.orchestrator.clone(), fixture.child.clone());
        draw(&mut fixture.state, &child, DrawingKind::Svg, "<svg/>");
        apply(
            &mut fixture.state,
            [
                Message::SelectSession(child.clone()),
                Message::CloseViewer,
                Message::SelectSession(orchestrator),
                Message::SelectSession(child),
            ],
        );

        assert!(fixture.state.viewer.is_none());
    }

    #[test]
    fn selecting_another_session_closes_the_popup() {
        let mut fixture = orchestrated();
        let host = partitur_widget_host::testing::RecordingWidgetHost::new();
        fixture.state.widget_host = Box::new(host.clone());
        let (orchestrator, child) = (fixture.orchestrator.clone(), fixture.child.clone());
        draw(
            &mut fixture.state,
            &orchestrator,
            DrawingKind::Html,
            "<p>hi</p>",
        );
        let Some(Viewer::Page(view)) = fixture.state.viewer else {
            panic!("the page is open");
        };

        apply(&mut fixture.state, [notification_of(&child)]);

        assert!(fixture.state.viewer.is_none());
        assert_eq!(
            host.calls().last(),
            Some(&partitur_widget_host::testing::WidgetCall::Close { view })
        );
    }

    #[test]
    fn the_other_sessions_popup_takes_its_place() {
        let mut fixture = orchestrated();
        let (orchestrator, child) = (fixture.orchestrator.clone(), fixture.child.clone());
        draw(
            &mut fixture.state,
            &child,
            DrawingKind::Svg,
            "<svg id='c'/>",
        );
        draw(
            &mut fixture.state,
            &orchestrator,
            DrawingKind::Svg,
            "<svg id='o'/>",
        );
        assert!(shows_svg(&fixture.state, "<svg id='o'/>"));

        apply(&mut fixture.state, [notification_of(&child)]);

        assert!(shows_svg(&fixture.state, "<svg id='c'/>"));
    }

    #[test]
    fn a_popup_that_waited_holds_the_prompts_focus_until_it_closes() {
        let mut fixture = orchestrated();
        let (orchestrator, child) = (fixture.orchestrator.clone(), fixture.child.clone());
        // The popup's own work: a drawing is parsed off the loop.
        apply(&mut fixture.state, [Message::SelectSession(child.clone())]);
        apply(
            &mut fixture.state,
            [Message::SelectSession(orchestrator.clone())],
        );
        let focused = update(&mut fixture.state, Message::SelectSession(child.clone())).units();
        apply(&mut fixture.state, [Message::SelectSession(orchestrator)]);
        draw(&mut fixture.state, &child, DrawingKind::Svg, "<svg/>");

        let opened = update(&mut fixture.state, Message::SelectSession(child));
        assert!(fixture.state.viewer.is_some());
        assert_eq!(
            opened.units(),
            focused,
            "the drawing's work takes the place of the focus"
        );

        let idle = update(&mut fixture.state, Message::Tick).units();
        let closed = update(&mut fixture.state, Message::Key(BareKey::Escape));
        assert!(fixture.state.viewer.is_none());
        assert_eq!(closed.units(), idle + 1, "the prompt box gets the focus");
    }

    #[test]
    fn escape_closes_a_popup_that_waited_and_stops_no_turn() {
        let mut fixture = orchestrated();
        let child = fixture.child.clone();
        draw(&mut fixture.state, &child, DrawingKind::Svg, "<svg/>");
        apply(&mut fixture.state, [Message::SelectSession(child)]);
        assert_eq!(fixture.state.tab, Tab::Session);
        let before = cancels(&fixture.backend);

        apply(&mut fixture.state, [Message::Key(BareKey::Escape)]);

        assert!(fixture.state.viewer.is_none());
        assert_eq!(cancels(&fixture.backend), before);
    }

    #[test]
    fn a_popup_stays_open_while_its_session_goes_on() {
        let mut fixture = orchestrated();
        let orchestrator = fixture.orchestrator.clone();
        draw(
            &mut fixture.state,
            &orchestrator,
            DrawingKind::Svg,
            "<svg/>",
        );

        crate::test_support::feed(
            &mut fixture.state,
            &orchestrator,
            partitur_core::TranscriptRecord::AgentText("Have a look.".into()),
        );
        apply(&mut fixture.state, [Message::SelectSession(orchestrator)]);

        assert!(shows_svg(&fixture.state, "<svg/>"));
    }

    #[test]
    fn an_error_message_is_shown_in_the_error_bar() {
        let mut state = state();

        apply(&mut state, [Message::Error("the folder vanished".into())]);

        let mut ui = simulator(view(&state));
        ui.find("the folder vanished").unwrap();
    }

    #[test]
    fn ctrl_and_a_digit_select_the_tabs() {
        let press = |character: &str, modifiers| keyboard::Event::KeyPressed {
            key: Key::Character(character.into()),
            modified_key: Key::Character(character.into()),
            physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
            location: keyboard::Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        };

        assert_eq!(
            shortcut(press("1", Modifiers::COMMAND)),
            Some(Message::SelectTab(Tab::Projects))
        );
        assert_eq!(
            shortcut(press("2", Modifiers::COMMAND)),
            Some(Message::SelectTab(Tab::Session))
        );
        assert_eq!(
            shortcut(press("3", Modifiers::COMMAND)),
            Some(Message::SelectTab(Tab::Spec))
        );
        assert_eq!(
            shortcut(press("4", Modifiers::COMMAND)),
            Some(Message::SelectTab(Tab::Env))
        );
        // Without Ctrl a digit is no tab: it picks an option of an open question.
        assert_eq!(
            shortcut(press("2", Modifiers::empty())),
            Some(Message::Key(BareKey::Digit(2)))
        );
        assert_eq!(
            shortcut(press("5", Modifiers::COMMAND)),
            Some(Message::SelectTab(Tab::Review))
        );
        assert_eq!(shortcut(press("6", Modifiers::COMMAND)), None);
    }

    #[test]
    fn the_physical_digit_keys_select_the_tabs_on_other_layouts() {
        let press = |code, modifiers| keyboard::Event::KeyPressed {
            key: Key::Character("&".into()),
            modified_key: Key::Character("&".into()),
            physical_key: key::Physical::Code(code),
            location: keyboard::Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        };

        assert_eq!(
            shortcut(press(key::Code::Digit1, Modifiers::COMMAND)),
            Some(Message::SelectTab(Tab::Projects))
        );
        assert_eq!(
            shortcut(press(key::Code::Digit2, Modifiers::COMMAND)),
            Some(Message::SelectTab(Tab::Session))
        );
        assert_eq!(
            shortcut(press(key::Code::Digit3, Modifiers::COMMAND)),
            Some(Message::SelectTab(Tab::Spec))
        );
        assert_eq!(
            shortcut(press(key::Code::Digit4, Modifiers::COMMAND)),
            Some(Message::SelectTab(Tab::Env))
        );
        assert_eq!(
            shortcut(press(key::Code::Digit5, Modifiers::COMMAND)),
            Some(Message::SelectTab(Tab::Review))
        );
        assert_eq!(shortcut(press(key::Code::Digit6, Modifiers::COMMAND)), None);
        assert_eq!(shortcut(press(key::Code::Digit1, Modifiers::empty())), None);
    }

    #[test]
    fn a_digit_typed_by_another_key_wins_over_the_physical_position() {
        let event = keyboard::Event::KeyPressed {
            key: Key::Character("7".into()),
            modified_key: Key::Character("7".into()),
            physical_key: key::Physical::Code(key::Code::Digit1),
            location: keyboard::Location::Standard,
            modifiers: Modifiers::COMMAND,
            text: None,
            repeat: false,
        };

        assert_eq!(shortcut(event), None);
    }

    #[test]
    fn every_window_action_asks_for_a_window_task() {
        for action in [
            WindowAction::Drag,
            WindowAction::ToggleMaximize,
            WindowAction::Minimize,
            WindowAction::Close,
            WindowAction::Menu,
            WindowAction::Resize(window::Direction::SouthEast),
        ] {
            let mut state = state();
            assert_eq!(
                update(&mut state, Message::Window(action)).units(),
                1,
                "{action:?}"
            );
        }
    }

    #[test]
    fn pressing_the_bottom_right_corner_resizes_the_window() {
        let mut state = state();
        state.chrome = chrome(Platform::Other);
        let mut ui = simulator(view(&state));
        ui.click(Id::new("resize-south-east")).unwrap();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [Message::Window(WindowAction::Resize(
                window::Direction::SouthEast
            ))]
        );
    }

    #[test]
    fn a_maximized_window_has_no_resize_edges() {
        let mut state = state();
        state.chrome = chrome(Platform::Other);
        apply(&mut state, [Message::Maximized(true)]);
        assert!(
            simulator(view(&state))
                .find(Id::new("resize-north"))
                .is_err()
        );
    }

    #[test]
    fn a_resize_asks_whether_the_window_is_maximized() {
        let mut state = state();
        assert_eq!(update(&mut state, Message::Resized).units(), 1);
        apply(&mut state, [Message::Maximized(true)]);
        assert!(state.maximized);
        apply(&mut state, [Message::Maximized(false)]);
        assert!(!state.maximized);
    }

    /// Hands the app of `state` a notifier that records what it is asked to show.
    fn notified(state: &mut State) -> RecordingNotifier {
        let notifier = RecordingNotifier::new();
        state.app.set_notifier(Box::new(notifier.clone()));
        notifier
    }

    /// The bodies of the notices `notifier` was asked to show, oldest first.
    fn shown_bodies(notifier: &RecordingNotifier) -> Vec<String> {
        notifier
            .calls()
            .into_iter()
            .filter_map(|call| match call {
                NotifierCall::Show(notice) => Some(notice.body),
                NotifierCall::Withdraw(_) => None,
            })
            .collect()
    }

    /// The backend's report that the turn of `session` failed.
    fn failure(session: &SessionId) -> Message {
        Message::Backend(BackendEvent::Update {
            session: session.clone(),
            update: AgentUpdate::Failed("the agent crashed".into()),
        })
    }

    /// What `task` asks of the window, in order, answering every question for the latest
    /// window with `window`.
    fn window_actions(task: Task<Message>, window: window::Id) -> Vec<String> {
        task_outcome(task, window).0
    }

    /// What `task` asks of the window, as [`window_actions`] tells it, and the messages it
    /// ends in.
    fn task_outcome(task: Task<Message>, window: window::Id) -> (Vec<String>, Vec<Message>) {
        use futures::StreamExt;
        use iced_test::runtime::{self, Action};

        let Some(mut actions) = runtime::task::into_stream(task) else {
            return (Vec::new(), Vec::new());
        };
        let mut asked = Vec::new();
        let mut messages = Vec::new();
        while let Some(action) = futures::executor::block_on(actions.next()) {
            let action = match action {
                Action::Window(action) => action,
                Action::Output(message) => {
                    messages.push(message);
                    continue;
                }
                _ => continue,
            };
            match action {
                runtime::window::Action::GetLatest(reply) => {
                    asked.push("latest".to_owned());
                    let _ = reply.send(Some(window));
                }
                runtime::window::Action::RequestUserAttention(id, attention) => {
                    assert_eq!(id, window);
                    asked.push(format!("attention {attention:?}"));
                }
                runtime::window::Action::GainFocus(id) => {
                    assert_eq!(id, window);
                    asked.push("focus".to_owned());
                }
                _ => asked.push("another".to_owned()),
            }
        }
        (asked, messages)
    }

    #[test]
    fn focus_events_reach_the_core() {
        let mut fixture = plain();
        let notifier = notified(&mut fixture.state);
        let session = fixture.session.clone();

        apply(
            &mut fixture.state,
            [Message::Focus(false), failure(&session)],
        );

        let bodies = shown_bodies(&notifier);
        assert!(
            bodies.iter().any(|body| body.ends_with("— failed")),
            "{bodies:?}"
        );
    }

    #[test]
    fn boot_takes_what_holds_as_the_notices_starting_point() {
        let dir = crate::test_support::temp_dir();
        let (backends, default) = single_claude();
        let store = MemoryStore::new();
        let backend = RecordingBackend::default();
        let files =
            partitur_core::testing::MemoryFiles::on_disk().with_settings_from(store.clone());
        let mut app = App::load(
            Box::new(backend.clone()),
            Box::new(store.clone()),
            Box::new(store),
            Box::new(MemoryGit::new()),
            Box::new(files.clone()),
            backends,
            default,
            GlobalSettings::default(),
            Box::new(partitur_core::testing::FixedClock::default()),
        )
        .unwrap();
        let project = partitur_core::testing::open_project(&mut app, &files, dir.path()).unwrap();
        let session = app
            .new_session(project, partitur_core::Scope::Project)
            .unwrap();
        let mut state = boot(app, mpsc::unbounded().1, mpsc::unbounded().1).0;
        let notifier = notified(&mut state);
        // The focus is told to the core directly, so the failure's update is the first to
        // sync after boot: only boot's own sync lets it count as a change.
        state.app.set_window_focused(false);
        let request = backend
            .calls()
            .iter()
            .find_map(partitur_core::testing::Call::as_new_session)
            .map(|(request, _, _)| request)
            .unwrap();

        apply(
            &mut state,
            [Message::Backend(BackendEvent::RequestFailed {
                request,
                session: session.clone(),
                error: partitur_core::SessionFailure::AgentExited,
            })],
        );

        let bodies = shown_bodies(&notifier);
        assert!(
            bodies.iter().any(|body| body.ends_with("— failed")),
            "{bodies:?}"
        );
    }

    #[test]
    fn nothing_shows_while_the_window_is_focused() {
        let mut fixture = plain();
        let notifier = notified(&mut fixture.state);
        let session = fixture.session.clone();

        apply(
            &mut fixture.state,
            [Message::Focus(true), failure(&session)],
        );
        // Seen while focused, the failure does not show once the focus is gone either.
        apply(&mut fixture.state, [Message::Focus(false)]);

        assert_eq!(shown_bodies(&notifier), Vec::<String>::new());
    }

    #[test]
    fn a_shown_notice_asks_the_desktop_for_the_users_attention() {
        let mut fixture = plain();
        let _notifier = notified(&mut fixture.state);
        let session = fixture.session.clone();
        apply(&mut fixture.state, [Message::Focus(false)]);
        let window = window::Id::unique();

        let task = update(&mut fixture.state, failure(&session));

        assert_eq!(
            window_actions(task, window),
            ["latest", "attention Some(Informational)"]
        );
        // The request is handed out once.
        assert!(!fixture.state.app.take_attention_request());
        assert_eq!(
            window_actions(update(&mut fixture.state, Message::Tick), window),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_click_opens_the_session() {
        let mut fixture = orchestrated();
        let child = fixture.child.clone();
        fixture.state.tab = Tab::Projects;
        let window = window::Id::unique();

        let task = update(
            &mut fixture.state,
            Message::Notifier(NotifierEvent::Clicked {
                key: NoticeKey::Session(child.clone()),
                token: None,
            }),
        );

        assert_eq!(fixture.state.app.current_session(), Some(child.clone()));
        assert_eq!(fixture.state.tab, Tab::Session);
        assert_eq!(fixture.state.projects.cursor, Some(child));
        assert_eq!(fixture.state.error, None);
        assert_eq!(window_actions(task, window), ["latest", "focus"]);
    }

    #[test]
    fn a_click_with_an_activation_token_opens_the_session_and_raises_the_window() {
        let mut fixture = orchestrated();
        let child = fixture.child.clone();
        fixture.state.tab = Tab::Projects;
        let window = window::Id::unique();

        let task = update(
            &mut fixture.state,
            Message::Notifier(NotifierEvent::Clicked {
                key: NoticeKey::Session(child.clone()),
                token: Some("plasma-token-1".into()),
            }),
        );

        assert_eq!(fixture.state.app.current_session(), Some(child.clone()));
        assert_eq!(fixture.state.tab, Tab::Session);
        assert_eq!(fixture.state.projects.cursor, Some(child));
        assert_eq!(fixture.state.error, None);
        assert_eq!(window_actions(task, window), ["latest", "focus"]);
    }

    #[test]
    fn a_click_on_the_update_notification_with_a_token_raises_the_window() {
        // The click also opens the release page, and `window_actions` runs that too: an
        // opener that cannot start keeps it out of the user's browser.
        let mut layer = partitur_core::SettingsLayer::default();
        layer
            .set(
                partitur_core::Level::Global,
                "link_opener",
                "partitur-no-such-opener",
            )
            .unwrap();
        let mut fixture = crate::test_support::plain_with(
            MemoryStore::new(),
            GlobalSettings {
                layer,
                ..GlobalSettings::default()
            },
        );
        let _updates = updating(&mut fixture.state, "0.6.0");
        found(&mut fixture.state, "0.7.0");
        let window = window::Id::unique();

        let task = update(
            &mut fixture.state,
            Message::Notifier(NotifierEvent::Clicked {
                key: NoticeKey::Update,
                token: Some("plasma-token-2".into()),
            }),
        );

        let (asked, messages) = task_outcome(task, window);
        assert!(asked.contains(&"focus".to_owned()));
        // The configured opener was the one tried, and it failed to start.
        assert!(
            messages.iter().any(|message| matches!(
                message,
                Message::Error(error) if error.contains("partitur-no-such-opener")
            )),
            "{messages:?}"
        );
    }

    #[test]
    fn a_click_on_a_childs_permission_opens_the_orchestrator() {
        use partitur_core::{
            PermissionId, PermissionKind, PermissionOption, PermissionOptionId, ToolCallId,
            ToolKind,
        };

        let mut fixture = orchestrated();
        let child = fixture.child.clone();
        let orchestrator = fixture.orchestrator.clone();
        let _notifier = notified(&mut fixture.state);
        apply(
            &mut fixture.state,
            [Message::Backend(BackendEvent::Update {
                session: child.clone(),
                update: AgentUpdate::PermissionRequested {
                    id: PermissionId(1),
                    tool_call_id: ToolCallId::new("t-1"),
                    title: "Run cargo test".into(),
                    kind: ToolKind::Execute,
                    options: vec![PermissionOption {
                        id: PermissionOptionId::new("allow"),
                        name: "Allow once".into(),
                        kind: PermissionKind::AllowOnce,
                    }],
                    name: None,
                    locations: Vec::new(),
                    partitur_tool: false,
                    command: None,
                },
            })],
        );
        // Somewhere else first, so the click has to bring the orchestrator back.
        apply(&mut fixture.state, [Message::SelectSession(child.clone())]);
        fixture.state.tab = Tab::Projects;

        apply(
            &mut fixture.state,
            [Message::Notifier(NotifierEvent::Clicked {
                key: NoticeKey::Session(child),
                token: None,
            })],
        );

        assert_eq!(fixture.state.app.current_session(), Some(orchestrator));
        assert_eq!(fixture.state.tab, Tab::Session);
        assert_eq!(fixture.state.error, None);
    }

    #[test]
    fn a_click_for_a_session_that_is_gone_does_nothing() {
        let mut fixture = plain();
        fixture.state.tab = Tab::Projects;
        let current = fixture.state.app.current_session();

        apply(
            &mut fixture.state,
            [Message::Notifier(NotifierEvent::Clicked {
                key: NoticeKey::Session(SessionId::new()),
                token: None,
            })],
        );

        assert_eq!(fixture.state.app.current_session(), current);
        assert_eq!(fixture.state.tab, Tab::Projects);
        assert_eq!(fixture.state.error, None);
    }

    #[test]
    fn a_notifier_failure_shows_once_in_the_error_bar() {
        let mut state = state();
        let failed = |text: &str| Message::Notifier(NotifierEvent::Failed(text.into()));

        apply(&mut state, [failed("no notification server")]);
        assert_eq!(state.error.as_deref(), Some("no notification server"));

        apply(&mut state, [Message::DismissError, failed("still none")]);
        assert_eq!(state.error, None);
    }

    #[test]
    fn the_windows_focus_events_become_focus_messages() {
        let status = event::Status::Ignored;
        let id = window::Id::unique();
        let message = |event| focus_message(Event::Window(event), status, id);

        assert_eq!(message(window::Event::Focused), Some(Message::Focus(true)));
        assert_eq!(
            message(window::Event::Unfocused),
            Some(Message::Focus(false))
        );
        assert_eq!(message(window::Event::Rescaled(2.0)), None);
    }

    #[test]
    fn a_dropped_file_becomes_a_drop_message() {
        let status = event::Status::Ignored;
        let id = window::Id::unique();
        let path = PathBuf::from("/tmp/a.png");

        let close = Event::Window(window::Event::CloseRequested);
        assert_eq!(
            close_requested(close.clone(), status, id),
            Some(Message::Window(WindowAction::Close))
        );
        assert_eq!(dropped(close, status, id), None);
        let hovered = Event::Window(window::Event::FileHovered(path.clone()));
        assert_eq!(close_requested(hovered, status, id), None);
        assert_eq!(
            dropped(
                Event::Window(window::Event::FileDropped(path.clone())),
                status,
                id
            ),
            Some(Message::Session(SessionMessage::Dropped(path.clone())))
        );
        assert_eq!(
            dropped(Event::Window(window::Event::FileHovered(path)), status, id),
            None
        );
    }

    fn comma(modifiers: Modifiers) -> keyboard::Event {
        keyboard::Event::KeyPressed {
            key: Key::Character(",".into()),
            modified_key: Key::Character(",".into()),
            physical_key: key::Physical::Code(key::Code::Comma),
            location: keyboard::Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        }
    }

    #[test]
    fn ctrl_comma_opens_the_settings() {
        assert_eq!(
            shortcut(comma(Modifiers::COMMAND)),
            Some(Message::Settings(SettingsMessage::Open))
        );
        assert_eq!(shortcut(comma(Modifiers::empty())), None);
        assert_eq!(shortcut(comma(Modifiers::COMMAND | Modifiers::SHIFT)), None);
        assert_eq!(shortcut(comma(Modifiers::ALT)), None);
    }

    #[test]
    fn the_gear_button_opens_the_settings() {
        let mut state = state();
        let mut ui = simulator(view(&state));
        ui.click(Id::new("settings-gear")).unwrap();
        let messages: Vec<_> = ui.into_messages().collect();
        assert_eq!(messages, [Message::Settings(SettingsMessage::Open)]);

        apply(&mut state, messages);
        assert!(state.app.settings().is_some());
        let mut ui = simulator(view(&state));
        assert!(ui.find("Settings").is_ok());
        assert!(
            ui.find("Changes apply as you make them · running sessions keep theirs")
                .is_ok()
        );
    }

    #[test]
    fn escape_closes_the_settings() {
        for escape in [Message::Key(BareKey::Escape), Message::FieldEscape] {
            let mut state = state();
            apply(&mut state, [Message::Settings(SettingsMessage::Open)]);
            assert!(state.app.settings().is_some());

            apply(&mut state, [escape]);

            assert!(state.app.settings().is_none());
        }
    }

    #[test]
    fn the_close_button_and_the_backdrop_close_the_settings() {
        let mut state = state();
        apply(&mut state, [Message::Settings(SettingsMessage::Open)]);
        let mut ui = simulator(view(&state));
        ui.click(Id::new("settings-close")).unwrap();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [Message::Settings(SettingsMessage::Close)]
        );

        let mut ui = iced_test::Simulator::with_size(
            crate::settings(),
            Size::new(1200.0, 900.0),
            view(&state),
        );
        ui.point_at(Point::new(4.0, 400.0));
        for event in iced_test::simulator::click() {
            ui.simulate([event]);
        }
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [Message::Settings(SettingsMessage::Close)]
        );
    }

    #[test]
    fn the_settings_open_over_the_page_only() {
        let mut state = state();
        apply(&mut state, [Message::Jump(JumpMessage::Open)]);
        apply(&mut state, [Message::Settings(SettingsMessage::Open)]);
        assert!(state.app.settings().is_none());
        assert!(state.jump.is_some());

        let mut state = self::state();
        apply(&mut state, [Message::Settings(SettingsMessage::Open)]);
        apply(
            &mut state,
            [
                Message::Jump(JumpMessage::Open),
                Message::SelectTab(Tab::Session),
            ],
        );
        assert!(state.jump.is_none());
        assert_eq!(state.tab, Tab::Projects);
        assert!(state.app.settings().is_some());
    }

    #[test]
    fn the_gear_does_nothing_while_a_sheet_is_open() {
        let mut state = state();
        apply(&mut state, [Message::Jump(JumpMessage::Open)]);
        let mut ui = simulator(view(&state));
        // The backdrop covers the page, so the gear is under it.
        assert!(ui.click(Id::new("settings-gear")).is_ok());
        assert!(
            ui.into_messages()
                .all(|message| message != Message::Settings(SettingsMessage::Open))
        );
    }
}
