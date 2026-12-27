//! The iced graphical user interface for navigating sessions and writing prompts.
//!
//! [`run`] opens the Partitur window: a toolbar, which is the window's title bar, with the wordmark at its left, the button that
//! opens the search panel at its right and the Projects, Session, Spec and Env tabs centered
//! between them, and the active tab's content below. A link opener started from the window
//! runs in the process environment [`run`] is given. The MCP App widgets of tool calls are
//! drawn from the frames of the widget engine [`run`] is given. The desktop notifications of
//! sessions go to the notifier the given [`App`] holds, and what that notifier reports
//! arrives on the receiver [`run`] is given: a click opens its session and raises the window.

pub(crate) mod app;
pub(crate) mod away;
mod background;
pub(crate) mod badge;
mod branch_controls;
pub(crate) mod breadcrumb;
pub(crate) mod bridge;
mod chrome;
mod clock;
pub(crate) mod confirm_sheet;
pub(crate) mod controls;
pub(crate) mod ellipsis;
pub(crate) mod env_view;
pub(crate) mod flow_rail;
pub(crate) mod frame_view;
pub(crate) mod home_path;
pub(crate) mod icon;
pub(crate) mod jump;
pub(crate) mod layout;
pub(crate) mod link;
pub(crate) mod lookups;
pub(crate) mod markdown_cache;
pub(crate) mod new_session_sheet;
mod notices;
pub(crate) mod open_sheet;
pub(crate) mod paste;
mod prepare;
mod previews;
pub(crate) mod projects_view;
mod prose;
pub(crate) mod quit_sheet;
pub(crate) mod review_view;
pub(crate) mod selectable;
pub(crate) mod session_view;
mod setting_controls;
pub(crate) mod settings_sheet;
mod sheet;
pub(crate) mod spec_view;
mod status_pills;
pub(crate) mod style;
pub(crate) mod theme;
mod thumbnails;
pub(crate) mod tokens_label;
pub(crate) mod toolbar;
mod updates;
pub(crate) mod viewer;
pub(crate) mod widgets;

#[cfg(test)]
mod snapshots;
#[cfg(test)]
mod test_support;

use iced::widget::Widget as _;
use std::borrow::Cow;
use std::cell::Cell;
use std::sync::Arc;

use futures::channel::mpsc::UnboundedReceiver;
use iced::widget::space;
use iced::widget::text::LineHeight;
use iced::{Element, Pixels, Settings, Subscription, Task, Theme, window};
use partitur_core::{
    App, Attachments, BackendEvent, ConfigEvent, FilesEvent, GitEvent, HostEvent, NotifierEvent,
    ProjectSettingsEvent, Search, SearchEvent, StoreEvent, ToolCall, UpdatesEvent,
};
use partitur_process::ProcessEnv;
use partitur_widget_host::{WidgetHost, WidgetHostEvent};

use crate::app::Message;
use crate::chrome::{Platform, chrome, window_settings};

/// The items the `transcript_bench` example measures; not part of the supported interface.
#[doc(hidden)]
pub mod bench {
    pub use crate::markdown_cache::MarkdownCache;
    pub use crate::widgets::Widgets;

    /// The Session tab's view and state.
    pub mod session_view {
        pub use crate::session_view::{SessionState, view};
    }

    /// The markdown style.
    pub mod style {
        pub use crate::style::markdown;
    }

    /// The fonts and sizes the window starts with.
    pub mod theme {
        pub use crate::theme::{DARK, FONTS, TEXT, UI, theme};
    }
}

/// How long [`run`] keeps the window open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Run {
    /// Until the user closes the window.
    UntilClosed,
    /// Until the window has drawn its first frame, then the application exits on its own.
    FirstFrame,
}

/// Opens the Partitur window for `app` and runs it until `run` says it ends: until the window
/// is closed, or until it has drawn its first frame.
///
/// Every event `events`, `host_events`, `git_events`, `store_events` and `files_events` yield is
/// applied to `app` as it arrives, and every call `tool_calls` yields is handled by it; the
/// backend, the port of the hosts, the git port, the store's queue, the files port and the tool
/// server keep the matching senders. A failed write to the store shows in the error bar. Widgets
/// are shown through `widget_host`, which reports what its views do through `widget_events`. The
/// files attached to a prompt are kept through `attachments`. The search panel searches the
/// sessions' conversations through `search`, which answers through `search_events`. The sessions'
/// desktop notices go to the notifier `app` holds ([`App::set_notifier`]), which reports clicks and
/// failures through `notifier_events`, the update checker's answers arrive through `updates_events`
/// and the config file's through `config_events` and the project settings files' through
/// `project_settings_events`; a receiver whose senders are gone reports nothing. A configured link
/// opener runs in `env`, added to the inherited environment; its thread waits while `env` is
/// still pending, the window never does.
/// The window's colors follow the desktop's light or dark preference.
///
/// # Errors
///
/// Returns an [`iced::Error`] when the window or its renderer cannot be created.
///
/// # Examples
///
/// ```no_run
/// use partitur_core::{App, GlobalSettings};
/// # use partitur_core::testing::{
/// #     MemoryFiles, MemoryGit, MemoryStore, RecordingBackend, single_claude,
/// # };
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # let (backend, store, git) = (RecordingBackend::new(), MemoryStore::new(), MemoryGit::new());
/// # let files = MemoryFiles::new();
/// # let (backends, default) = single_claude();
/// let global = GlobalSettings::default();
/// let app = App::load(
///     Box::new(backend),
///     Box::new(store.clone()),
///     Box::new(store),
///     Box::new(git),
///     Box::new(files),
///     backends,
///     default,
///     global,
///     Box::new(partitur_core::testing::FixedClock::default()),
/// )?;
/// let (_sender, events) = futures::channel::mpsc::unbounded();
/// let (_host_sender, host_events) = futures::channel::mpsc::unbounded();
/// let (_git_sender, git_events) = futures::channel::mpsc::unbounded();
/// let (_store_sender, store_events) = futures::channel::mpsc::unbounded();
/// let (_files_sender, files_events) = futures::channel::mpsc::unbounded();
/// let (_caller, tool_calls) = futures::channel::mpsc::unbounded();
/// let widget_host = Box::new(partitur_widget_host::NoWidgetHost);
/// let (_engine, widget_events) = futures::channel::mpsc::unbounded();
/// let attachments = std::sync::Arc::new(partitur_core::NoAttachments);
/// let search = Box::new(partitur_core::NoSearch);
/// let (_searcher, search_events) = futures::channel::mpsc::unbounded();
/// let (_notifier, notifier_events) = futures::channel::mpsc::unbounded();
/// let (_checker, updates_events) = futures::channel::mpsc::unbounded();
/// let (_config, config_events) = futures::channel::mpsc::unbounded();
/// let (_project_settings, project_settings_events) = futures::channel::mpsc::unbounded();
/// let env = partitur_process::ProcessEnv::ready(Vec::new());
/// partitur_iced::run(
///     app,
///     events,
///     host_events,
///     git_events,
///     store_events,
///     files_events,
///     tool_calls,
///     widget_host,
///     widget_events,
///     attachments,
///     search,
///     search_events,
///     notifier_events,
///     updates_events,
///     config_events,
///     project_settings_events,
///     partitur_iced::Run::UntilClosed,
///     env,
/// )?;
/// # Ok(())
/// # }
/// ```
#[expect(
    clippy::too_many_arguments,
    reason = "each port of the application is handed over on its own"
)]
pub fn run(
    app: App,
    events: UnboundedReceiver<BackendEvent>,
    host_events: UnboundedReceiver<HostEvent>,
    git_events: UnboundedReceiver<GitEvent>,
    store_events: UnboundedReceiver<StoreEvent>,
    files_events: UnboundedReceiver<FilesEvent>,
    tool_calls: UnboundedReceiver<ToolCall>,
    widget_host: Box<dyn WidgetHost>,
    widget_events: UnboundedReceiver<WidgetHostEvent>,
    attachments: Arc<dyn Attachments>,
    search: Box<dyn Search>,
    search_events: UnboundedReceiver<SearchEvent>,
    notifier_events: UnboundedReceiver<NotifierEvent>,
    updates_events: UnboundedReceiver<UpdatesEvent>,
    config_events: UnboundedReceiver<ConfigEvent>,
    project_settings_events: UnboundedReceiver<ProjectSettingsEvent>,
    run: Run,
    env: ProcessEnv,
) -> iced::Result {
    let chrome = chrome(Platform::current());
    // iced takes the boot logic as an `Fn`, yet `app` and the receivers can be handed over
    // only once, so the closure moves them out of a cell.
    let widgets = (
        widget_host,
        widget_events,
        attachments,
        search,
        search_events,
    );
    let ports = (
        host_events,
        git_events,
        store_events,
        files_events,
        notifier_events,
        updates_events,
        config_events,
        project_settings_events,
    );
    let seed = Cell::new(Some((app, events, ports, tool_calls, widgets, env)));
    let boot = move || match seed.take() {
        Some((app, events, ports, tool_calls, widgets, env)) => {
            let (
                host_events,
                git_events,
                store_events,
                files_events,
                notifier_events,
                updates_events,
                config_events,
                project_settings_events,
            ) = ports;
            let (widget_host, widget_events, attachments, search, search_events) = widgets;
            let (mut state, task) = app::boot(app, events, tool_calls);
            state.process_env = env;
            state.chrome = chrome;
            state.widget_host = widget_host;
            state.attachments = attachments;
            state.search = search;
            let hosts = bridge::host_events(host_events);
            let git = bridge::git_events(git_events);
            let store = bridge::store_events(store_events);
            let files = bridge::files_events(files_events);
            let widgets = bridge::widget_events(widget_events);
            let searches = bridge::search_events(search_events);
            let notifier = bridge::notifier_events(notifier_events);
            let updates = bridge::updates_events(updates_events);
            let config = bridge::config_events(config_events);
            let project_settings = bridge::project_settings_events(project_settings_events);
            (
                Shell(Some(state), run),
                Task::batch([
                    task,
                    hosts,
                    git,
                    store,
                    files,
                    widgets,
                    searches,
                    notifier,
                    updates,
                    config,
                    project_settings,
                ]),
            )
        }
        None => (Shell(None, run), Task::none()),
    };

    iced::application(boot, Shell::update, Shell::view)
        .settings(settings())
        .title("Partitur")
        .window(window_settings(chrome))
        .subscription(Shell::subscription)
        .theme(Shell::theme)
        .run()
}

/// The settings every renderer of the interface starts with: the bundled fonts, Inter as
/// the default font, the interface's text size and its line height, 1.3 times the size.
pub(crate) fn settings() -> Settings {
    Settings {
        fonts: theme::FONTS.into_iter().map(Cow::Borrowed).collect(),
        font: theme::UI,
        text_size: Pixels(theme::TEXT),
        line_height: LineHeight::Relative(1.3),
        ..Settings::default()
    }
}

/// The subscription that reports the window's frames for a run that ends with the first one,
/// and none for a run that lasts until the window is closed.
fn frame_listener(run: Run) -> Option<Subscription<Message>> {
    match run {
        Run::UntilClosed => None,
        Run::FirstFrame => Some(window::frames().map(|_| Message::FrameDrawn)),
    }
}

/// The state iced holds: the interface's [`State`](app::State), absent only if iced booted a
/// second time after the app and the receivers were handed over. iced boots once; the
/// absent case shows an empty window rather than panicking.
struct Shell(Option<app::State>, Run);

impl Shell {
    /// Without an interface the only messages are the first frame and the request to close the
    /// window, and either ends the application.
    fn update(&mut self, message: Message) -> Task<Message> {
        self.0
            .as_mut()
            .map_or_else(iced::exit, |state| app::update(state, message))
    }

    fn view(&self) -> Element<'_, Message> {
        self.0.as_ref().map_or_else(|| space().boxed(), app::view)
    }

    /// The theme for the desktop's preference; the dark one before the interface booted.
    fn theme(&self) -> Theme {
        theme::theme(self.0.as_ref().map(|state| state.mode).unwrap_or_default())
    }

    fn subscription(&self) -> Subscription<Message> {
        let app = self
            .0
            .as_ref()
            .map_or_else(app::close_requests, app::subscription);
        Subscription::batch(std::iter::once(app).chain(frame_listener(self.1)))
    }
}

#[cfg(test)]
mod tests {
    use iced::Size;

    use super::{Run, frame_listener};
    use crate::chrome::window_icon;

    #[test]
    fn the_embedded_window_icon_decodes_at_256_pixels() {
        let size = window_icon().map(|icon| icon.into_raw().1);
        assert_eq!(size, Some(Size::new(256, 256)));
    }

    #[test]
    fn only_a_run_to_the_first_frame_listens_for_frames() {
        assert!(frame_listener(Run::FirstFrame).is_some());
        assert!(frame_listener(Run::UntilClosed).is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_desktop_entry_names_the_windows_application_id() {
        let entry = include_str!("../../../packaging/linux/mhert.partitur.desktop");
        let id = crate::chrome::APPLICATION_ID;
        assert!(entry.lines().any(|line| line == format!("Icon={id}")));
        assert!(
            entry
                .lines()
                .any(|line| line == format!("StartupWMClass={id}"))
        );
        assert!(entry.lines().any(|line| line == "Exec=partitur"));
    }
}
