#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::HashSet;

use futures::channel::mpsc;
use iced::advanced::renderer::Headless;
use iced::theme::Mode;
use iced::{Point, Size, mouse};
use iced_test::runtime::user_interface::{self, UserInterface};
use iced_test::{Simulator, simulator};
use partitur_core::testing::{MemoryGit, MemoryStore, RecordingBackend, single_claude};
use partitur_core::{
    App, GlobalSettings, Level, ProjectSettings, SessionId, SettingsLayer, ToolCallId, ToolContent,
    ToolKind, ToolStatus, TranscriptRecord, Widget, WidgetSlot,
};
use partitur_widget_host::testing::{RecordingWidgetHost, WidgetCall, premultiplied};
use partitur_widget_host::{
    LatestFrame, ViewId, WidgetCursor, WidgetHostEvent, WidgetInput, WidgetPage,
};
use partitur_widget_host::{WidgetTheme, content_security_policy};
use serde_json::Value;

use super::*;
use crate::app::{Message, State, Tab, boot, update, view};
use crate::session_view::{SessionMessage, Visible};
use crate::test_support::{Plain, deliver_widget, feed, first_output, plain_on, shown};
use crate::viewer::{Shown, Viewer};

const META: &str = r#"{"ui":{"csp":{"connectDomains":["https://api.example.com"]}}}"#;
const INPUT: &str = r#"{"issueKey":"PROJ-1"}"#;
const RESULT: &str = r#"{"content":[{"type":"text","text":"PROJ-1 is open"}]}"#;

fn widget() -> Widget {
    Widget {
        server: "atlassian".into(),
        uri: "ui://jira/issue".into(),
        html: "<p>PROJ-1</p>".into(),
        meta: META.into(),
    }
}

fn call_id() -> ToolCallId {
    ToolCallId::new("w1")
}

/// The tool call `w1` with its widget in `slot`.
fn call(slot: WidgetSlot) -> TranscriptRecord {
    TranscriptRecord::ToolCall {
        id: call_id(),
        title: "getJiraIssue".into(),
        kind: ToolKind::Other,
        status: ToolStatus::Completed,
        content: vec![ToolContent::Text("PROJ-1 is open".into())],
        locations: Vec::new(),
        raw_input: Some(INPUT.into()),
        call_result: None,
        widget: Some(slot),
    }
}

/// The update that brings the result of the call `w1`.
fn result_arrives() -> TranscriptRecord {
    TranscriptRecord::ToolCallUpdate {
        id: call_id(),
        title: None,
        kind: None,
        status: None,
        content: None,
        raw_output: None,
        raw_input: None,
        call_result: Some(RESULT.into()),
        widget: None,
    }
}

fn loading() -> WidgetSlot {
    WidgetSlot::Loading {
        server: "atlassian".into(),
        uri: "ui://jira/issue".into(),
    }
}

/// The frame event that announces a `width` by `height` picture of `view`.
fn frame(view: ViewId, width: u32, height: u32, rgba: &[u8]) -> WidgetHostEvent {
    let latest = LatestFrame::default();
    latest.put(&premultiplied(width, height, rgba));
    WidgetHostEvent::Frame { view, latest }
}

/// Has the engine paint a `width` by `height` picture of `view`, which is the frame shown
/// from then on.
fn paint(state: &mut State, view: ViewId, width: u32, height: u32, rgba: &[u8]) {
    let _task = deliver_widget(state, frame(view, width, height, rgba));
}

fn report(state: &mut State, session: &SessionId, record: TranscriptRecord) {
    feed(state, session, record);
}

/// A plain session on the Session tab.
fn on_screen() -> Plain {
    on_screen_on(MemoryStore::new())
}

/// [`on_screen`] over `store`.
fn on_screen_on(store: MemoryStore) -> Plain {
    let mut fixture = plain_on(store);
    fixture.state.tab = Tab::Session;
    fixture
}

/// A plain session on the Session tab whose call `w1` reported its widget as read.
fn with_widget() -> (Plain, ViewId) {
    with_widget_on(MemoryStore::new())
}

/// [`with_widget`] over `store`.
fn with_widget_on(store: MemoryStore) -> (Plain, ViewId) {
    let mut fixture = on_screen_on(store);
    let session = fixture.session.clone();
    report(
        &mut fixture.state,
        &session,
        call(WidgetSlot::Ready(widget())),
    );
    let view = opened(&fixture.host).unwrap();
    (fixture, view)
}

/// The view the last `open` named.
fn opened(host: &RecordingWidgetHost) -> Option<ViewId> {
    host.calls().iter().rev().find_map(|call| match call {
        WidgetCall::Open { view, .. } => Some(*view),
        _ => None,
    })
}

/// The JSON texts posted to `view`, parsed.
fn posted(host: &RecordingWidgetHost, view: ViewId) -> Vec<Value> {
    host.calls()
        .iter()
        .filter_map(|call| match call {
            WidgetCall::Post { view: to, json } if *to == view => {
                Some(serde_json::from_str(json).unwrap())
            }
            _ => None,
        })
        .collect()
}

fn page_says(state: &mut State, view: ViewId, json: &str) -> iced::Task<Message> {
    deliver_widget(
        state,
        WidgetHostEvent::Message {
            view,
            json: json.into(),
        },
    )
}

fn view_says(state: &mut State, view: ViewId, message: WidgetViewMessage) {
    let _task = update(state, Message::WidgetView(view, message));
}

/// The user clicks the view `view`: a press and its release.
fn click(state: &mut State, view: ViewId) {
    for input in [
        WidgetInput::Press {
            x: 5.0,
            y: 5.0,
            button: partitur_widget_host::MouseButton::Left,
        },
        WidgetInput::Release {
            x: 5.0,
            y: 5.0,
            button: partitur_widget_host::MouseButton::Left,
        },
    ] {
        view_says(state, view, WidgetViewMessage::Input(input));
    }
}

/// The page of `view` reports that it is `height` pixels tall.
fn measured(state: &mut State, view: ViewId, height: u32) {
    let _task = page_says(state, view, &size_changed(height));
}

/// A window tall enough to show a view of the greatest height, which scrolls when its page
/// is taller, whole under the rows above it.
const TALL: Size = Size::new(1024.0, 1400.0);

/// The simulator of the window of `state` at [`TALL`].
fn tall(state: &State) -> Simulator<'_, Message> {
    Simulator::with_size(iced::Settings::default(), TALL, view(state))
}

fn size_changed(height: u32) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","method":"ui/notifications/size-changed","params":{{"height":{height}}}}}"#
    )
}

const INITIALIZE: &str = r#"{"jsonrpc":"2.0","id":1,"method":"ui/initialize","params":{}}"#;
const INITIALIZED: &str = r#"{"jsonrpc":"2.0","method":"ui/notifications/initialized"}"#;

fn unavailable(error: &str) -> String {
    format!("Widget unavailable: {error}")
}

/// The messages the window of `state` publishes in one frame drawn with the widget
/// state of `cache`, and the cache to draw the next frame with.
fn one_frame(
    state: &State,
    renderer: &mut iced::Renderer,
    cache: user_interface::Cache,
) -> (Vec<Message>, user_interface::Cache) {
    one_frame_at(state, Size::new(1024.0, 768.0), renderer, cache)
}

/// [`one_frame`] in a window of `size`.
fn one_frame_at(
    state: &State,
    size: Size,
    renderer: &mut iced::Renderer,
    cache: user_interface::Cache,
) -> (Vec<Message>, user_interface::Cache) {
    let mut ui = UserInterface::build(view(state), size, cache, renderer);
    let mut messages = Vec::new();
    let _ = ui.update(
        &[iced::Event::Window(iced::window::Event::RedrawRequested(
            iced::time::Instant::now(),
        ))],
        mouse::Cursor::Unavailable,
        renderer,
        &mut iced::advanced::clipboard::Null,
        &mut messages,
    );
    (messages, ui.into_cache())
}

fn renderer() -> iced::Renderer {
    futures::executor::block_on(<iced::Renderer as Headless>::new(
        iced::Font::DEFAULT,
        iced::Pixels(16.0),
        Some("tiny-skia"),
    ))
    .unwrap()
}

/// The application booted again on `store`, with the session `session` selected and
/// the Session tab shown, and the widget engine it talks to.
fn reopened(store: &MemoryStore, session: &SessionId) -> (State, RecordingWidgetHost) {
    let (backends, default) = single_claude();
    let files = partitur_core::testing::MemoryFiles::on_disk().with_settings_from(store.clone());
    let app = App::load(
        Box::new(RecordingBackend::new()),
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
    let mut state = boot(app, mpsc::unbounded().1, mpsc::unbounded().1).0;
    let host = RecordingWidgetHost::new();
    state.widget_host = Box::new(host.clone());
    state.app.select_session(session.clone()).unwrap();
    crate::test_support::settle_store(&mut state, store);
    let _task = update(&mut state, Message::SelectTab(Tab::Session));
    (state, host)
}

#[test]
fn ready_widget_opens_a_view_with_csp_and_theme() {
    let mut fixture = on_screen();
    let session = fixture.session.clone();
    let _task = update(&mut fixture.state, Message::SystemTheme(Mode::Light));
    report(
        &mut fixture.state,
        &session,
        call(WidgetSlot::Ready(widget())),
    );
    let _task = update(&mut fixture.state, Message::Tick);

    let opens: Vec<WidgetCall> = fixture
        .host
        .calls()
        .into_iter()
        .filter(|call| matches!(call, WidgetCall::Open { .. }))
        .collect();
    let view = opened(&fixture.host).unwrap();
    assert_eq!(
        opens,
        [WidgetCall::Open {
            view,
            page: WidgetPage {
                html: "<p>PROJ-1</p>".into(),
                csp: content_security_policy(META),
                theme: WidgetTheme::Light,
            },
        }]
    );
    assert!(
        content_security_policy(META).contains("connect-src 'self' https://api.example.com;"),
        "the page runs under the declared policy"
    );
}

#[test]
fn loading_widget_shows_pending_row() {
    let mut fixture = on_screen();
    let session = fixture.session.clone();
    report(&mut fixture.state, &session, call(loading()));

    assert_eq!(opened(&fixture.host), None);
    let mut ui = simulator(view(&fixture.state));
    assert_eq!(shown(&mut ui, LOADING), 1);
}

#[test]
fn frame_replaces_pending_row() {
    let (mut fixture, view_id) = with_widget();
    measured(&mut fixture.state, view_id, 160);
    let mut ui = simulator(view(&fixture.state));
    assert_eq!(shown(&mut ui, LOADING), 1);
    drop(ui);

    paint(
        &mut fixture.state,
        view_id,
        2,
        1,
        &[255, 0, 0, 255, 0, 0, 255, 255],
    );

    let mut ui = simulator(view(&fixture.state));
    assert_eq!(shown(&mut ui, LOADING), 0);
    let shown_view = fixture
        .state
        .widgets
        .view(&fixture.session, &call_id())
        .unwrap();
    assert!(shown_view.frame.is_some());
    // The picture fills the transcript's width at the view's height.
    let bounds = ui.find(id(view_id)).unwrap().bounds();
    assert!((bounds.height - 160.0).abs() < 0.5, "{bounds:?}");
    assert!(bounds.width > 600.0, "{bounds:?}");
}

// A page that never says how tall it is, like one that found nothing to draw in its result,
// takes no room under the tool call and shows no frame, yet is told its width inside the
// frame and keeps painting, so that it can still report a height. Once it reports one, it
// shows in its frame at that height.
#[test]
fn a_view_takes_no_room_until_its_page_reports_a_height() {
    let (mut fixture, view_id) = with_widget();
    paint(&mut fixture.state, view_id, 1, 1, &[0, 0, 0, 255]);
    let mut ui = simulator(view(&fixture.state));
    assert_eq!(shown(&mut ui, LOADING), 0);
    let hidden = ui.find(id(view_id)).unwrap().bounds();
    assert!(hidden.height.abs() < 0.5, "{hidden:?}");
    let label = ui.find("tools").unwrap().bounds();
    let control = ui.find("expand").unwrap().bounds();
    // No gap is left under the row: the row's padding below its label is all there is.
    assert!(
        (below_the_row(&mut ui, hidden) - 8.0).abs() < 0.5,
        "{hidden:?}"
    );
    drop(ui);
    let (messages, _) = one_frame(
        &fixture.state,
        &mut renderer(),
        user_interface::Cache::default(),
    );
    let told: Vec<f32> = messages
        .iter()
        .filter_map(|message| match message {
            Message::WidgetView(of, WidgetViewMessage::Sized { width, .. }) if *of == view_id => {
                Some(*width)
            }
            _ => None,
        })
        .collect();
    assert_eq!(told.len(), 1, "{messages:?}");
    assert!(
        (told[0] - (control.x + control.width - label.x)).abs() < 0.5,
        "{told:?}"
    );
    assert!(
        !messages.iter().any(|message| matches!(
            message,
            Message::WidgetView(_, WidgetViewMessage::Visible(false))
        )),
        "{messages:?}"
    );

    let _task = page_says(&mut fixture.state, view_id, &size_changed(200));
    let mut ui = simulator(view(&fixture.state));
    let shown = ui.find(id(view_id)).unwrap().bounds();
    assert!((shown.height - 200.0).abs() < 0.5, "{shown:?}");
    assert!(
        (below_the_row(&mut ui, shown) - (8.0 + 6.0 + 8.0)).abs() < 0.5,
        "{shown:?}"
    );
}

/// How far below the bottom of the `tools` row's label the text or view `what` starts.
fn below_the_row(ui: &mut Simulator<'_, Message>, what: iced::Rectangle) -> f32 {
    let label = ui.find("tools").unwrap().bounds();
    what.y - (label.y + label.height)
}

// A widget sits in a frame like the tool call's row above it: the same border and
// padding, the view inside, at the width it is told. The loading row is framed alike; the
// line that says a widget is unavailable is not.
#[test]
fn a_widget_is_framed_like_the_tool_rows() {
    // The row's padding below its label, the gap, and the frame's padding above the view.
    let framed = 8.0 + 6.0 + 8.0;
    let mut fixture = on_screen();
    let session = fixture.session.clone();
    report(&mut fixture.state, &session, call(loading()));
    let mut ui = simulator(view(&fixture.state));
    let reading = ui.find(LOADING).unwrap().bounds();
    assert!(
        (below_the_row(&mut ui, reading) - framed).abs() < 0.5,
        "{reading:?}"
    );
    drop(ui);

    // An open view's loading row is as tall as the view, the words in its middle.
    let (mut fixture, view_id) = with_widget();
    measured(&mut fixture.state, view_id, 160);
    let mut ui = simulator(view(&fixture.state));
    let opening = ui.find(LOADING).unwrap().bounds();
    let middle = (160.0 - opening.height) / 2.0;
    assert!(
        (below_the_row(&mut ui, opening) - framed - middle).abs() < 0.5,
        "{opening:?}"
    );
    drop(ui);

    paint(&mut fixture.state, view_id, 1, 1, &[0, 0, 0, 255]);
    let mut ui = simulator(view(&fixture.state));
    let shown = ui.find(id(view_id)).unwrap().bounds();
    assert!(
        (below_the_row(&mut ui, shown) - framed).abs() < 0.5,
        "{shown:?}"
    );
    // Inside the frame the view lines up with the row's label and its control.
    let label = ui.find("tools").unwrap().bounds();
    let control = ui.find("expand").unwrap().bounds();
    assert!((shown.x - label.x).abs() < 0.5, "{shown:?} {label:?}");
    assert!(
        (shown.x + shown.width - (control.x + control.width)).abs() < 0.5,
        "{shown:?} {control:?}"
    );
    drop(ui);
    // The width the view is told is the width inside the frame.
    let (messages, _) = one_frame(
        &fixture.state,
        &mut renderer(),
        user_interface::Cache::default(),
    );
    let told: Vec<f32> = messages
        .iter()
        .filter_map(|message| match message {
            Message::WidgetView(of, WidgetViewMessage::Sized { width, .. }) if *of == view_id => {
                Some(*width)
            }
            _ => None,
        })
        .collect();
    assert_eq!(told, [shown.width]);

    let mut fixture = on_screen();
    let session = fixture.session.clone();
    report(
        &mut fixture.state,
        &session,
        call(WidgetSlot::Failed {
            server: "atlassian".into(),
            uri: "ui://jira/issue".into(),
            error: "resource not found".into(),
        }),
    );
    let mut ui = simulator(view(&fixture.state));
    let note = ui
        .find(unavailable("resource not found").as_str())
        .unwrap()
        .bounds();
    assert!(
        (below_the_row(&mut ui, note) - (8.0 + 6.0)).abs() < 0.5,
        "{note:?}"
    );
}

// A picture is the frame shown as soon as its event is handled, with no round trip through
// the renderer, and each later one takes its place with a greater number.
#[test]
fn a_frame_is_shown_as_soon_as_it_arrives() {
    let (mut fixture, view_id) = with_widget();
    let shown_frame = |state: &State| {
        state
            .widgets
            .view(&fixture.session, &call_id())
            .unwrap()
            .frame
            .as_ref()
            .map(|frame| (frame.generation(), frame.size(), frame.pixels()))
    };

    let task = deliver_widget(&mut fixture.state, frame(view_id, 1, 1, &[255, 0, 0, 255]));
    assert_eq!(task.units(), 0, "nothing goes to the renderer first");
    assert_eq!(
        shown_frame(&fixture.state),
        Some((1, (1, 1), vec![0, 0, 255, 255])),
        "in BGRA"
    );
    let mut ui = simulator(view(&fixture.state));
    assert_eq!(shown(&mut ui, LOADING), 0);
    drop(ui);

    let task = deliver_widget(
        &mut fixture.state,
        frame(view_id, 2, 1, &[0, 0, 255, 255, 0, 255, 0, 255]),
    );
    assert_eq!(task.units(), 0);
    assert_eq!(
        shown_frame(&fixture.state),
        Some((2, (2, 1), vec![255, 0, 0, 255, 0, 255, 0, 255]))
    );

    // A picture whose pixels do not fill its size keeps the frame before.
    let _task = deliver_widget(&mut fixture.state, frame(view_id, 2, 2, &[9; 4]));
    assert_eq!(shown_frame(&fixture.state).unwrap().0, 2);

    // An announcement whose picture was taken already changes nothing.
    let _task = deliver_widget(
        &mut fixture.state,
        WidgetHostEvent::Frame {
            view: view_id,
            latest: LatestFrame::default(),
        },
    );
    assert_eq!(shown_frame(&fixture.state).unwrap().0, 2);

    // What arrives for a closed view changes nothing, and empties its slot.
    let closed = frame(ViewId(999), 1, 1, &[1, 1, 1, 255]);
    let WidgetHostEvent::Frame { latest, .. } = &closed else {
        unreachable!()
    };
    let latest = latest.clone();
    assert_eq!(deliver_widget(&mut fixture.state, closed).units(), 0);
    assert_eq!(latest.take(), None, "a closed view's slot is emptied");
    assert_eq!(shown_frame(&fixture.state).unwrap().0, 2);
}

#[test]
fn initialize_from_view_is_answered_through_post() {
    let (mut fixture, view_id) = with_widget();

    let _task = page_says(&mut fixture.state, view_id, INITIALIZE);
    let _task = page_says(&mut fixture.state, view_id, INITIALIZED);

    let posts = posted(&fixture.host, view_id);
    assert_eq!(posts[0]["id"], 1);
    assert_eq!(posts[0]["result"]["protocolVersion"], "2026-01-26");
    assert_eq!(posts[0]["result"]["hostContext"]["theme"], "dark");
    assert_eq!(posts[1]["method"], "ui/notifications/tool-input");
    assert_eq!(posts[1]["params"]["arguments"]["issueKey"], "PROJ-1");
    assert_eq!(posts.len(), 2);

    // A result that arrives later goes to the page at once.
    let session = fixture.session.clone();
    report(&mut fixture.state, &session, result_arrives());
    let posts = posted(&fixture.host, view_id);
    assert_eq!(posts[2]["method"], "ui/notifications/tool-result");
    assert_eq!(posts[2]["params"]["content"][0]["text"], "PROJ-1 is open");
    // Only once.
    let _task = update(&mut fixture.state, Message::Tick);
    assert_eq!(posted(&fixture.host, view_id).len(), 3);
}

#[test]
fn open_link_from_view_uses_link_opener() {
    let store = MemoryStore::new();
    let mut layer = SettingsLayer::default();
    layer
        .set(Level::Project, "link_opener", "partitur-no-such-opener -x")
        .unwrap();
    store.set_default_settings(ProjectSettings {
        project: layer,
        ..ProjectSettings::default()
    });
    let (mut fixture, view_id) = with_widget_on(store);

    click(&mut fixture.state, view_id);
    let task = page_says(
        &mut fixture.state,
        view_id,
        r#"{"jsonrpc":"2.0","id":2,"method":"ui/open-link","params":{"url":"https://example.com/PROJ-1"}}"#,
    );

    let Message::Error(error) = first_output(task) else {
        panic!("the opener cannot start");
    };
    assert!(
        error.starts_with(
            "cannot open https://example.com/PROJ-1 with partitur-no-such-opener -x: "
        ),
        "{error}"
    );
    assert_eq!(posted(&fixture.host, view_id)[0]["id"], 2);

    // A scheme the bridge refuses opens nothing.
    click(&mut fixture.state, view_id);
    let task = page_says(
        &mut fixture.state,
        view_id,
        r#"{"jsonrpc":"2.0","id":3,"method":"ui/open-link","params":{"url":"file:///etc/passwd"}}"#,
    );
    assert_eq!(task.units(), 0);
}

// A widget opens links only on the user's click, one per click, whichever way it asks.
#[test]
fn a_widget_opens_one_link_per_click_and_none_on_its_own() {
    let (mut fixture, view_id) = with_widget();
    let asks = |state: &mut State, id: u32| {
        page_says(
            state,
            view_id,
            &format!(
                r#"{{"jsonrpc":"2.0","id":{id},"method":"ui/open-link","params":{{"url":"https://example.com/{id}"}}}}"#
            ),
        )
        .units()
    };
    let follows = |state: &mut State| {
        deliver_widget(
            state,
            WidgetHostEvent::OpenLink {
                view: view_id,
                url: "https://example.com/followed".into(),
            },
        )
        .units()
    };
    // No click: neither way opens anything, however often the widget asks.
    for id in 1..=5 {
        assert_eq!(asks(&mut fixture.state, id), 0, "{id}");
    }
    assert_eq!(follows(&mut fixture.state), 0);
    // The page is still answered.
    assert_eq!(posted(&fixture.host, view_id).len(), 5);

    // One click opens one link.
    click(&mut fixture.state, view_id);
    assert_eq!(asks(&mut fixture.state, 6), 1);
    assert_eq!(asks(&mut fixture.state, 7), 0);
    assert_eq!(follows(&mut fixture.state), 0);
    click(&mut fixture.state, view_id);
    assert_eq!(follows(&mut fixture.state), 1);
    assert_eq!(asks(&mut fixture.state, 8), 0);

    // A click on another view gives this one nothing, nor does moving the pointer.
    view_says(
        &mut fixture.state,
        view_id,
        WidgetViewMessage::Input(WidgetInput::Move { x: 1.0, y: 1.0 }),
    );
    assert_eq!(asks(&mut fixture.state, 9), 0);
}

// A link the user follows in the page is kept from navigating it, and reported instead.
#[test]
fn a_followed_link_opens_with_the_link_opener_within_the_allowed_schemes() {
    let store = MemoryStore::new();
    let mut layer = SettingsLayer::default();
    layer
        .set(Level::Project, "link_opener", "partitur-no-such-opener -x")
        .unwrap();
    store.set_default_settings(ProjectSettings {
        project: layer,
        ..ProjectSettings::default()
    });
    let (mut fixture, view_id) = with_widget_on(store);
    let followed = |state: &mut State, view, url: &str| {
        deliver_widget(
            state,
            WidgetHostEvent::OpenLink {
                view,
                url: url.into(),
            },
        )
    };

    click(&mut fixture.state, view_id);
    let task = followed(&mut fixture.state, view_id, "https://example.com/x");
    let Message::Error(error) = first_output(task) else {
        panic!("the opener cannot start");
    };
    assert!(
        error.starts_with("cannot open https://example.com/x with partitur-no-such-opener -x: "),
        "{error}"
    );
    click(&mut fixture.state, view_id);
    assert_eq!(
        followed(&mut fixture.state, view_id, "mailto:a@example.com").units(),
        1
    );
    // A scheme the bridge refuses opens nothing, and nor does a closed view's link.
    for url in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "partitur-app://view-1/",
    ] {
        click(&mut fixture.state, view_id);
        assert_eq!(
            followed(&mut fixture.state, view_id, url).units(),
            0,
            "{url}"
        );
    }
    assert_eq!(
        followed(&mut fixture.state, ViewId(999), "https://example.com/x").units(),
        0
    );
}

#[test]
fn resize_from_view_changes_height_within_bounds() {
    let (mut fixture, view_id) = with_widget();
    view_says(
        &mut fixture.state,
        view_id,
        WidgetViewMessage::Sized {
            width: 700.0,
            scale: 2.0,
        },
    );
    let resize = |height| WidgetCall::Resize {
        view: view_id,
        width: 700,
        height,
        scale: 2.0,
    };
    assert_eq!(fixture.host.calls().last(), Some(&resize(160)));

    let _task = page_says(&mut fixture.state, view_id, &size_changed(2000));
    assert_eq!(fixture.host.calls().last(), Some(&resize(640)));
    let height = |state: &State| {
        state
            .widgets
            .view(&fixture.session, &call_id())
            .unwrap()
            .height
    };
    assert_eq!(height(&fixture.state), 640);
    let mut ui = simulator(view(&fixture.state));
    let bounds = ui.find(id(view_id)).unwrap().bounds();
    assert!((bounds.height - 640.0).abs() < 0.5, "{bounds:?}");
    drop(ui);

    let _task = page_says(&mut fixture.state, view_id, &size_changed(10));
    assert_eq!(fixture.host.calls().last(), Some(&resize(80)));
    assert_eq!(height(&fixture.state), 80);

    let _task = page_says(&mut fixture.state, view_id, &size_changed(300));
    assert_eq!(fixture.host.calls().last(), Some(&resize(300)));
}

#[test]
fn the_page_learns_its_width_and_greatest_height() {
    let (mut fixture, view_id) = with_widget();
    let sized = |width| WidgetViewMessage::Sized { width, scale: 1.0 };
    view_says(&mut fixture.state, view_id, sized(700.4));
    let _task = page_says(&mut fixture.state, view_id, INITIALIZE);
    let posts = posted(&fixture.host, view_id);
    assert_eq!(
        posts[0]["result"]["hostContext"]["containerDimensions"],
        serde_json::json!({"width": 700, "maxHeight": MAX_HEIGHT})
    );

    let _task = page_says(&mut fixture.state, view_id, INITIALIZED);
    let before = posted(&fixture.host, view_id).len();
    view_says(&mut fixture.state, view_id, sized(512.0));
    // The same width again tells the page nothing new.
    view_says(&mut fixture.state, view_id, sized(512.0));
    let posts = posted(&fixture.host, view_id);
    assert_eq!(posts.len(), before + 1);
    assert_eq!(
        posts[before]["method"],
        "ui/notifications/host-context-changed"
    );
    assert_eq!(
        posts[before]["params"],
        serde_json::json!({"containerDimensions": {"width": 512, "maxHeight": MAX_HEIGHT}})
    );
}

// A page reports 0 before it has laid itself out; taking it would shrink the view to the
// least height and grow it again a moment later.
#[test]
fn a_reported_height_of_zero_keeps_the_height() {
    let (mut fixture, view_id) = with_widget();
    let calls = fixture.host.calls().len();
    let _task = page_says(&mut fixture.state, view_id, &size_changed(0));
    assert_eq!(fixture.host.calls().len(), calls);
    let shown_view = fixture
        .state
        .widgets
        .view(&fixture.session, &call_id())
        .unwrap();
    assert_eq!(shown_view.height, DEFAULT_HEIGHT);
}

#[test]
fn a_view_reports_its_width_and_a_new_scale_resizes_it() {
    let (mut fixture, view_id) = with_widget();
    let _task = update(&mut fixture.state, Message::Rescaled(1.5));
    let mut renderer = renderer();
    let (messages, _cache) = one_frame(
        &fixture.state,
        &mut renderer,
        user_interface::Cache::default(),
    );
    let sized = messages.iter().find_map(|message| match message {
        Message::WidgetView(view, WidgetViewMessage::Sized { width, scale }) => {
            Some((*view, *width, *scale))
        }
        _ => None,
    });
    let (view, width, scale) = sized.unwrap();
    assert_eq!((view, scale), (view_id, 1.5));
    assert!(width > 600.0, "{width}");

    view_says(
        &mut fixture.state,
        view_id,
        WidgetViewMessage::Sized { width, scale },
    );
    let _task = update(&mut fixture.state, Message::Rescaled(2.0));
    let Some(WidgetCall::Resize { scale, height, .. }) = fixture.host.calls().last().cloned()
    else {
        panic!("the view is resized at the new scale");
    };
    assert_eq!((scale, height), (2.0, 160));
}

#[test]
fn theme_change_reaches_open_widgets() {
    let (mut fixture, view_id) = with_widget();
    let _task = page_says(&mut fixture.state, view_id, INITIALIZED);
    let before = posted(&fixture.host, view_id).len();

    let _task = update(&mut fixture.state, Message::SystemTheme(Mode::Light));
    let _task = update(&mut fixture.state, Message::SystemTheme(Mode::Dark));
    let _task = update(&mut fixture.state, Message::SystemTheme(Mode::None));

    let posts = posted(&fixture.host, view_id);
    let themes: Vec<&Value> = posts
        .iter()
        .skip(before)
        .map(|post| {
            assert_eq!(post["method"], "ui/notifications/host-context-changed");
            &post["params"]["theme"]
        })
        .collect();
    assert_eq!(themes, ["light", "dark", "dark"]);

    let set: Vec<WidgetTheme> = fixture
        .host
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            WidgetCall::SetTheme { view, theme } if view == view_id => Some(theme),
            _ => None,
        })
        .collect();
    assert_eq!(
        set,
        [WidgetTheme::Light, WidgetTheme::Dark, WidgetTheme::Dark]
    );
}

#[test]
fn a_refused_theme_fails_the_view() {
    let (mut fixture, view_id) = with_widget();
    fixture.host.fail_next_call();
    let _task = update(&mut fixture.state, Message::SystemTheme(Mode::Light));
    let calls = fixture.host.calls();
    assert_eq!(
        calls[calls.len() - 2..],
        [
            WidgetCall::SetTheme {
                view: view_id,
                theme: WidgetTheme::Light
            },
            WidgetCall::Close { view: view_id }
        ]
    );
}

#[test]
fn failed_widget_falls_back_to_text() {
    let mut fixture = on_screen();
    let session = fixture.session.clone();
    report(
        &mut fixture.state,
        &session,
        call(WidgetSlot::Failed {
            server: "atlassian".into(),
            uri: "ui://jira/issue".into(),
            error: "resource not found".into(),
        }),
    );
    assert_eq!(opened(&fixture.host), None);
    let mut ui = simulator(view(&fixture.state));
    assert_eq!(shown(&mut ui, &unavailable("resource not found")), 1);
    // The call shows its text as it does without a widget.
    ui.click("expand").unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    for message in messages {
        let _task = update(&mut fixture.state, message);
    }
    let mut ui = simulator(view(&fixture.state));
    ui.click("getJiraIssue").unwrap();
    let messages: Vec<Message> = ui.into_messages().collect();
    for message in messages {
        let _task = update(&mut fixture.state, message);
    }
    let mut ui = simulator(view(&fixture.state));
    assert_eq!(shown(&mut ui, "PROJ-1 is open"), 1);
    assert_eq!(shown(&mut ui, &unavailable("resource not found")), 1);
}

#[test]
fn a_view_the_engine_refuses_or_breaks_falls_back_to_text() {
    let mut fixture = on_screen();
    let session = fixture.session.clone();
    fixture.host.fail_next_call();
    report(
        &mut fixture.state,
        &session,
        call(WidgetSlot::Ready(widget())),
    );
    let mut ui = simulator(view(&fixture.state));
    assert_eq!(
        shown(
            &mut ui,
            &unavailable("widget host unavailable: recording widget host")
        ),
        1
    );
    drop(ui);
    // It is not opened again while the session stays shown.
    let _task = update(&mut fixture.state, Message::Tick);
    assert_eq!(fixture.host.calls().len(), 1);

    let (mut fixture, view_id) = with_widget();
    let _task = deliver_widget(
        &mut fixture.state,
        WidgetHostEvent::Failed {
            view: view_id,
            error: "the renderer crashed".into(),
        },
    );
    assert_eq!(
        fixture.host.calls().last(),
        Some(&WidgetCall::Close { view: view_id })
    );
    let mut ui = simulator(view(&fixture.state));
    assert_eq!(shown(&mut ui, &unavailable("the renderer crashed")), 1);
    assert_eq!(shown(&mut ui, LOADING), 0);
    drop(ui);

    // A view whose command cannot be handed over fails the same way.
    let (mut fixture, view_id) = with_widget();
    fixture
        .host
        .fail_next_call_with(partitur_widget_host::WidgetHostError::Send("gone".into()));
    let _task = page_says(&mut fixture.state, view_id, INITIALIZE);
    let mut ui = simulator(view(&fixture.state));
    assert_eq!(
        shown(
            &mut ui,
            &unavailable("sending to the widget host failed: gone")
        ),
        1
    );
}

#[test]
fn offscreen_widget_is_hidden_and_shown_again() {
    let mut fixture = on_screen();
    let session = fixture.session.clone();
    for n in 0..400 {
        report(
            &mut fixture.state,
            &session,
            TranscriptRecord::UserText(format!("prompt {n}")),
        );
    }
    report(
        &mut fixture.state,
        &session,
        call(WidgetSlot::Ready(widget())),
    );
    let view_id = opened(&fixture.host).unwrap();
    let visibility = |host: &RecordingWidgetHost| -> Vec<bool> {
        host.calls()
            .iter()
            .filter_map(|call| match call {
                WidgetCall::SetVisible { visible, .. } => Some(*visible),
                _ => None,
            })
            .collect()
    };

    // At the end of the transcript the view is in sight and reports itself so.
    let mut renderer = renderer();
    let (messages, _cache) = one_frame(
        &fixture.state,
        &mut renderer,
        user_interface::Cache::default(),
    );
    assert!(
        messages.contains(&Message::WidgetView(
            view_id,
            WidgetViewMessage::Visible(true)
        )),
        "{messages:?}"
    );
    for message in messages {
        let _task = update(&mut fixture.state, message);
    }
    assert_eq!(visibility(&fixture.host), Vec::<bool>::new());

    // Scrolled to the top, its row is no longer laid out: the view stops painting.
    let at = |bottom| Visible {
        bottom,
        height: 768.0,
        width: 800.0,
    };
    let _task = update(
        &mut fixture.state,
        Message::Session(SessionMessage::Scrolled(at(1.0e6))),
    );
    assert_eq!(visibility(&fixture.host), [false]);
    let _task = update(&mut fixture.state, Message::Tick);
    assert_eq!(visibility(&fixture.host), [false]);

    // Back at the end, its row is laid out again and the view reports itself in sight.
    let _task = update(
        &mut fixture.state,
        Message::Session(SessionMessage::Scrolled(at(0.0))),
    );
    let (messages, _cache) = one_frame(
        &fixture.state,
        &mut renderer,
        user_interface::Cache::default(),
    );
    for message in messages {
        let _task = update(&mut fixture.state, message);
    }
    assert_eq!(visibility(&fixture.host), [false, true]);

    // A view that scrolls out of the viewport within the rows laid out says so.
    view_says(
        &mut fixture.state,
        view_id,
        WidgetViewMessage::Visible(false),
    );
    view_says(
        &mut fixture.state,
        view_id,
        WidgetViewMessage::Visible(false),
    );
    assert_eq!(visibility(&fixture.host), [false, true, false]);
    view_says(
        &mut fixture.state,
        view_id,
        WidgetViewMessage::Visible(true),
    );
    assert_eq!(visibility(&fixture.host), [false, true, false, true]);

    // Another tab hides it.
    let _task = update(&mut fixture.state, Message::SelectTab(Tab::Projects));
    assert_eq!(visibility(&fixture.host), [false, true, false, true, false]);
}

// iced's sensor counts a view as out of sight once both its top-left and its bottom-right
// corners are, which a view taller than the transcript's viewport is while its middle shows.
#[test]
fn a_tall_view_sticking_out_at_both_ends_stays_visible() {
    let (mut fixture, view_id) = painted_below_a_long_transcript();
    let _task = page_says(&mut fixture.state, view_id, &size_changed(2000));
    let mut renderer = renderer();
    let mut ui = UserInterface::build(
        view(&fixture.state),
        Size::new(1024.0, 520.0),
        user_interface::Cache::default(),
        &mut renderer,
    );
    let seen = |ui: &mut UserInterface<'_, Message, iced::Theme, iced::Renderer>,
                renderer: &mut iced::Renderer| {
        let mut messages = Vec::new();
        let _ = ui.update(
            &[iced::Event::Window(iced::window::Event::RedrawRequested(
                iced::time::Instant::now(),
            ))],
            mouse::Cursor::Unavailable,
            renderer,
            &mut iced::advanced::clipboard::Null,
            &mut messages,
        );
        messages
            .into_iter()
            .filter_map(|message| match message {
                Message::WidgetView(view, WidgetViewMessage::Visible(visible))
                    if view == view_id =>
                {
                    Some(visible)
                }
                _ => None,
            })
            .collect::<Vec<bool>>()
    };
    // The transcript is anchored at its end, so its offset counts from there.
    let scroll_up = |ui: &mut UserInterface<'_, Message, iced::Theme, iced::Renderer>,
                     renderer: &iced::Renderer,
                     by: f32| {
        ui.operate(
            renderer,
            &mut iced::advanced::widget::operation::scrollable::scroll_by(
                fixture.state.session.scroll.clone(),
                iced::widget::scrollable::AbsoluteOffset { x: 0.0, y: by },
            ),
        );
    };
    assert_eq!(seen(&mut ui, &mut renderer), [true]);

    // Scrolled up until both corners of the 640 pixels tall view are out of the shorter
    // viewport, its middle filling it, it stays in sight.
    scroll_up(&mut ui, &renderer, 200.0);
    assert_eq!(seen(&mut ui, &mut renderer), Vec::<bool>::new());

    // Scrolled on until none of it is left in sight, it is out of sight.
    scroll_up(&mut ui, &renderer, 1500.0);
    assert_eq!(seen(&mut ui, &mut renderer), [false]);
}

#[test]
fn pointer_input_reaches_the_view() {
    let (mut fixture, view_id) = with_widget();
    paint(&mut fixture.state, view_id, 1, 1, &[0, 0, 0, 255]);
    measured(&mut fixture.state, view_id, 2000);
    let mut ui = tall(&fixture.state);
    let bounds = ui.find(id(view_id)).unwrap().bounds();
    let at = Point::new(bounds.x + 10.0, bounds.y + 20.0);
    ui.point_at(at);
    let _ = ui.simulate([
        iced::Event::Mouse(mouse::Event::CursorMoved { position: at }),
        iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)),
        iced::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Right)),
        iced::Event::Mouse(mouse::Event::WheelScrolled {
            delta: mouse::ScrollDelta::Pixels { x: 0.0, y: -30.0 },
        }),
    ]);
    let outside = Point::new(bounds.x + 10.0, bounds.y - 30.0);
    ui.point_at(outside);
    let _ = ui.simulate([iced::Event::Mouse(mouse::Event::CursorMoved {
        position: outside,
    })]);
    let inputs: Vec<WidgetInput> = ui
        .into_messages()
        .filter_map(|message| match message {
            Message::WidgetView(view, WidgetViewMessage::Input(input)) if view == view_id => {
                Some(input)
            }
            _ => None,
        })
        .collect();
    let (x, y) = (10.0, 20.0);
    assert_eq!(
        inputs,
        [
            WidgetInput::Move { x, y },
            WidgetInput::Press {
                x,
                y,
                button: partitur_widget_host::MouseButton::Right
            },
            WidgetInput::Release {
                x,
                y,
                button: partitur_widget_host::MouseButton::Right
            },
            WidgetInput::Wheel {
                x,
                y,
                dx: 0.0,
                dy: -30.0,
                precise: true,
            },
            WidgetInput::Leave,
        ]
    );

    view_says(
        &mut fixture.state,
        view_id,
        WidgetViewMessage::Input(WidgetInput::Leave),
    );
    assert_eq!(
        fixture.host.calls().last(),
        Some(&WidgetCall::Input {
            view: view_id,
            input: WidgetInput::Leave
        })
    );
}

/// The pointer's look the window of `state` shows with the pointer at `at`.
fn interaction_at(state: &State, at: Point) -> mouse::Interaction {
    let mut renderer = renderer();
    let mut ui = UserInterface::build(
        view(state),
        Size::new(1024.0, 768.0),
        user_interface::Cache::default(),
        &mut renderer,
    );
    let (outcome, _) = ui.update(
        &[iced::Event::Mouse(mouse::Event::CursorMoved {
            position: at,
        })],
        mouse::Cursor::Available(at),
        &mut renderer,
        &mut iced::advanced::clipboard::Null,
        &mut Vec::new(),
    );
    match outcome {
        user_interface::State::Updated {
            mouse_interaction, ..
        } => mouse_interaction,
        user_interface::State::Outdated => panic!("the window is outdated"),
    }
}

#[test]
fn the_page_sets_the_pointers_look_over_its_view() {
    let (mut fixture, view_id) = with_widget();
    paint(&mut fixture.state, view_id, 1, 1, &[0, 0, 0, 255]);
    measured(&mut fixture.state, view_id, 160);
    let bounds = simulator(view(&fixture.state))
        .find(id(view_id))
        .unwrap()
        .bounds();
    let over = Point::new(bounds.x + 10.0, bounds.y + 20.0);
    let outside = Point::new(bounds.x + 10.0, bounds.y - 30.0);
    assert_eq!(
        interaction_at(&fixture.state, over),
        mouse::Interaction::Idle
    );

    let looks = [
        (WidgetCursor::Pointer, mouse::Interaction::Pointer),
        (WidgetCursor::Text, mouse::Interaction::Text),
        (WidgetCursor::Grab, mouse::Interaction::Grab),
        (WidgetCursor::Grabbing, mouse::Interaction::Grabbing),
        (WidgetCursor::NotAllowed, mouse::Interaction::NotAllowed),
        (
            WidgetCursor::ResizeHorizontal,
            mouse::Interaction::ResizingHorizontally,
        ),
        (
            WidgetCursor::ResizeVertical,
            mouse::Interaction::ResizingVertically,
        ),
        (WidgetCursor::Crosshair, mouse::Interaction::Crosshair),
        (WidgetCursor::Default, mouse::Interaction::Idle),
    ];
    for (cursor, look) in looks {
        let _task = deliver_widget(
            &mut fixture.state,
            WidgetHostEvent::Cursor {
                view: view_id,
                cursor,
            },
        );
        assert_eq!(interaction_at(&fixture.state, over), look, "{cursor:?}");
    }

    // Only over the view.
    let _task = deliver_widget(
        &mut fixture.state,
        WidgetHostEvent::Cursor {
            view: view_id,
            cursor: WidgetCursor::Pointer,
        },
    );
    assert_ne!(
        interaction_at(&fixture.state, outside),
        mouse::Interaction::Pointer
    );
    // A closed view's look changes nothing.
    let _task = deliver_widget(
        &mut fixture.state,
        WidgetHostEvent::Cursor {
            view: ViewId(999),
            cursor: WidgetCursor::Text,
        },
    );
    assert_eq!(
        interaction_at(&fixture.state, over),
        mouse::Interaction::Pointer
    );
}

// The wheel over a widget scrolls the widget alone: were the transcript to scroll as well,
// the widget would move away from under the pointer.
#[test]
fn the_wheel_over_a_view_is_kept_from_the_transcript() {
    let (mut fixture, view_id) = with_widget();
    paint(&mut fixture.state, view_id, 1, 1, &[0, 0, 0, 255]);
    measured(&mut fixture.state, view_id, 2000);
    let mut ui = tall(&fixture.state);
    let bounds = ui.find(id(view_id)).unwrap().bounds();
    let wheel = iced::Event::Mouse(mouse::Event::WheelScrolled {
        delta: mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 },
    });
    let over = Point::new(bounds.x + 10.0, bounds.y + 20.0);
    ui.point_at(over);
    assert_eq!(
        ui.simulate([wheel.clone()]),
        [iced::event::Status::Captured]
    );
    let outside = Point::new(bounds.x + 10.0, bounds.y - 30.0);
    ui.point_at(outside);
    let _ = ui.simulate([wheel]);
    let wheels = ui
        .into_messages()
        .filter(|message| {
            matches!(
                message,
                Message::WidgetView(_, WidgetViewMessage::Input(WidgetInput::Wheel { .. }))
            )
        })
        .count();
    assert_eq!(wheels, 1, "only the wheel over the view reaches it");
}

/// A session on the Session tab long enough to scroll, ending in the call `w1` whose
/// widget has painted a page taller than the greatest height, and the view.
fn painted_below_a_long_transcript() -> (Plain, ViewId) {
    let mut fixture = on_screen();
    let session = fixture.session.clone();
    for n in 0..60 {
        report(
            &mut fixture.state,
            &session,
            TranscriptRecord::UserText(format!("prompt {n}")),
        );
    }
    report(
        &mut fixture.state,
        &session,
        call(WidgetSlot::Ready(widget())),
    );
    let view_id = opened(&fixture.host).unwrap();
    paint(&mut fixture.state, view_id, 1, 1, &[0, 0, 0, 255]);
    measured(&mut fixture.state, view_id, 2000);
    (fixture, view_id)
}

/// Where `view` is on the screen, all of it in sight.
fn on_screen_bounds(ui: &mut Simulator<'_, Message>, view: ViewId) -> iced::Rectangle {
    let target = ui.find(id(view)).unwrap();
    let bounds = target.visible_bounds().unwrap();
    assert_eq!(
        bounds.size(),
        target.bounds().size(),
        "all of it is in sight"
    );
    bounds
}

fn wheel(y: f32) -> iced::Event {
    iced::Event::Mouse(mouse::Event::WheelScrolled {
        delta: mouse::ScrollDelta::Lines { x: 0.0, y },
    })
}

/// The wheel turns that reached `view` among `messages`, and whether the transcript
/// scrolled.
fn wheels_and_scrolls(messages: impl Iterator<Item = Message>, view: ViewId) -> (usize, bool) {
    let (mut wheels, mut scrolled) = (0, false);
    for message in messages {
        match message {
            Message::WidgetView(of, WidgetViewMessage::Input(WidgetInput::Wheel { .. }))
                if of == view =>
            {
                wheels += 1;
            }
            Message::Session(SessionMessage::Scrolled(_)) => scrolled = true,
            _ => {}
        }
    }
    (wheels, scrolled)
}

// iced's scrollable keeps the wheel to itself for a while after it scrolled, so a wheel
// that goes on turning once the pointer is over a widget would scroll the transcript past
// it. Over a widget the wheel is the widget's, at once.
#[test]
fn the_wheel_reaches_a_view_right_after_the_transcript_scrolled() {
    let (fixture, view_id) = painted_below_a_long_transcript();
    let mut ui = tall(&fixture.state);
    let bounds = on_screen_bounds(&mut ui, view_id);
    // Scrolling up by a line moves the view down by less than this, so the point stays on it.
    let over = Point::new(bounds.x + 10.0, bounds.y + 100.0);
    let above = Point::new(bounds.x + 10.0, bounds.y - 30.0);

    // The pointer comes onto the view right after the transcript scrolled.
    ui.point_at(above);
    let _ = ui.simulate([
        iced::Event::Mouse(mouse::Event::CursorMoved { position: above }),
        wheel(1.0),
    ]);
    ui.point_at(over);
    let _ = ui.simulate([
        iced::Event::Mouse(mouse::Event::CursorMoved { position: over }),
        wheel(-1.0),
        wheel(-1.0),
    ]);
    let (wheels, scrolled) = wheels_and_scrolls(ui.into_messages(), view_id);
    assert!(scrolled, "the first turn scrolls the transcript");
    assert_eq!(wheels, 2, "the turns over the view reach it");

    // The transcript scrolls the view under a pointer that stays where it is.
    let mut ui = tall(&fixture.state);
    ui.point_at(above);
    let _ = ui.simulate([
        iced::Event::Mouse(mouse::Event::CursorMoved { position: above }),
        wheel(1.0),
    ]);
    // Seen from the transcript's rows the pointer is on the view now, as it is after the
    // next frame is drawn.
    ui.point_at(over);
    let _ = ui.simulate([
        iced::Event::Window(iced::window::Event::RedrawRequested(
            iced::time::Instant::now(),
        )),
        wheel(-1.0),
    ]);
    let (wheels, _) = wheels_and_scrolls(ui.into_messages(), view_id);
    assert_eq!(wheels, 1);
}

/// The window of `state` at the widget state of `cache`, given `events` with the pointer
/// resting at `at`, and then a redraw when `redraw`: how many wheel turns reached `view`,
/// whether the transcript scrolled, and the cache for the next batch. The messages are
/// applied to `state`, as the application does before it draws again.
fn batch(
    state: &mut State,
    renderer: &mut iced::Renderer,
    cache: user_interface::Cache,
    (at, view_id): (Point, ViewId),
    events: &[iced::Event],
    redraw: bool,
) -> (usize, bool, user_interface::Cache) {
    let mut ui = UserInterface::build(view(state), TALL, cache, renderer);
    let mut messages = Vec::new();
    let cursor = mouse::Cursor::Available(at);
    let _ = ui.update(
        events,
        cursor,
        renderer,
        &mut iced::advanced::clipboard::Null,
        &mut messages,
    );
    if redraw {
        let _ = ui.update(
            &[iced::Event::Window(iced::window::Event::RedrawRequested(
                iced::time::Instant::now(),
            ))],
            cursor,
            renderer,
            &mut iced::advanced::clipboard::Null,
            &mut messages,
        );
    }
    let cache = ui.into_cache();
    let (wheels, scrolled) = wheels_and_scrolls(messages.clone().into_iter(), view_id);
    for message in messages {
        let _task = update(state, message);
    }
    (wheels, scrolled, cache)
}

// The pointer rests over the transcript while the wheel scrolls a widget under it. The
// frame sees no event that tells it the pointer is over it now: the pointer does not
// move, and the scrollable keeps the turns to itself. Still the next turn is the widget's,
// whether the window drew a frame between the turns or not.
#[test]
fn the_wheel_reaches_a_view_it_scrolled_under_a_resting_pointer() {
    for redraw in [false, true] {
        let (mut fixture, view_id) = painted_below_a_long_transcript();
        let bounds = on_screen_bounds(&mut tall(&fixture.state), view_id);
        let mut renderer = renderer();
        // Scrolled up by 200 pixels, the view's top is 50 pixels below the pointer.
        let at = Point::new(bounds.x + 10.0, bounds.y + 150.0);
        let mut ui = UserInterface::build(
            view(&fixture.state),
            TALL,
            user_interface::Cache::default(),
            &mut renderer,
        );
        ui.operate(
            &renderer,
            &mut iced::advanced::widget::operation::scrollable::scroll_by(
                fixture.state.session.scroll.clone(),
                iced::widget::scrollable::AbsoluteOffset { x: 0.0, y: 200.0 },
            ),
        );
        let cache = ui.into_cache();
        let moved = iced::Event::Mouse(mouse::Event::CursorMoved { position: at });
        let (wheels, _, cache) = batch(
            &mut fixture.state,
            &mut renderer,
            cache,
            (at, view_id),
            &[moved],
            true,
        );
        assert_eq!(wheels, 0);

        // A turn down scrolls the transcript by 60 pixels: the view is under the pointer.
        let (wheels, scrolled, cache) = batch(
            &mut fixture.state,
            &mut renderer,
            cache,
            (at, view_id),
            &[wheel(-1.0)],
            redraw,
        );
        assert!(scrolled, "the first turn scrolls the transcript ({redraw})");
        assert_eq!(wheels, 0, "the first turn is the transcript's ({redraw})");

        let (wheels, scrolled, _) = batch(
            &mut fixture.state,
            &mut renderer,
            cache,
            (at, view_id),
            &[wheel(-1.0)],
            redraw,
        );
        assert_eq!(wheels, 1, "the next turn reaches the view ({redraw})");
        assert!(!scrolled, "the transcript stays ({redraw})");
    }
}

// A widget whose page fits its view has nothing to scroll: the wheel over it scrolls the
// transcript, as a browser hands the scroll on to the page around a frame that cannot
// scroll, and it does not break the transcript's hold on the wheel either.
#[test]
fn the_wheel_over_a_widget_that_fits_scrolls_the_transcript() {
    let (mut fixture, view_id) = painted_below_a_long_transcript();
    let _task = page_says(&mut fixture.state, view_id, &size_changed(300));
    let mut ui: Simulator<'_, Message> = simulator(view(&fixture.state));
    let bounds = on_screen_bounds(&mut ui, view_id);
    assert!((bounds.height - 300.0).abs() < 0.5, "{bounds:?}");
    let over = Point::new(bounds.x + 10.0, bounds.y + 100.0);
    ui.point_at(over);
    assert_eq!(
        ui.simulate([
            iced::Event::Mouse(mouse::Event::CursorMoved { position: over }),
            wheel(1.0),
        ]),
        [iced::event::Status::Ignored, iced::event::Status::Captured],
        "the transcript took the turn"
    );
    let (wheels, scrolled) = wheels_and_scrolls(ui.into_messages(), view_id);
    assert_eq!(wheels, 0, "the widget gets none of the wheel");
    assert!(scrolled, "the transcript scrolls");

    // Right after the transcript scrolled the pointer onto it, too.
    let mut ui: Simulator<'_, Message> = simulator(view(&fixture.state));
    let above = Point::new(bounds.x + 10.0, bounds.y - 30.0);
    ui.point_at(above);
    let _ = ui.simulate([
        iced::Event::Mouse(mouse::Event::CursorMoved { position: above }),
        wheel(1.0),
    ]);
    ui.point_at(over);
    let _ = ui.simulate([
        iced::Event::Mouse(mouse::Event::CursorMoved { position: over }),
        wheel(-1.0),
        wheel(-1.0),
    ]);
    let (wheels, scrolled) = wheels_and_scrolls(ui.into_messages(), view_id);
    assert_eq!(wheels, 0);
    assert!(scrolled);
    // Its other input still reaches it.
    let mut ui: Simulator<'_, Message> = simulator(view(&fixture.state));
    ui.point_at(over);
    let _ = ui.simulate([
        iced::Event::Mouse(mouse::Event::CursorMoved { position: over }),
        iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
    ]);
    assert!(ui.into_messages().any(|message| matches!(
        message,
        Message::WidgetView(of, WidgetViewMessage::Input(WidgetInput::Press { .. }))
            if of == view_id
    )));
}

// A page taller than the greatest height scrolls inside its view, so the wheel over it is
// the widget's and the transcript stays.
#[test]
fn the_wheel_over_a_widget_taller_than_its_view_scrolls_the_widget() {
    let (mut fixture, view_id) = painted_below_a_long_transcript();
    let _task = page_says(&mut fixture.state, view_id, &size_changed(2000));
    let mut ui: Simulator<'_, Message> = simulator(view(&fixture.state));
    let bounds = ui.find(id(view_id)).unwrap().bounds();
    assert!((bounds.height - 640.0).abs() < 0.5, "{bounds:?}");
    let visible = ui.find(id(view_id)).unwrap().visible_bounds().unwrap();
    let over = Point::new(visible.x + 10.0, visible.y + 100.0);
    ui.point_at(over);
    assert_eq!(
        ui.simulate([
            iced::Event::Mouse(mouse::Event::CursorMoved { position: over }),
            wheel(-1.0),
            wheel(1.0),
        ]),
        [
            iced::event::Status::Ignored,
            iced::event::Status::Captured,
            iced::event::Status::Captured
        ]
    );
    let (wheels, scrolled) = wheels_and_scrolls(ui.into_messages(), view_id);
    assert_eq!(wheels, 2, "the turns over the view reach it");
    assert!(!scrolled, "the transcript stays");
}

// While a button is held, as when text is selected by dragging or the scrollbar is
// dragged, the wheel is left to the transcript as iced has it.
#[test]
fn the_wheel_is_left_to_the_transcript_while_a_button_is_held() {
    let (fixture, view_id) = painted_below_a_long_transcript();
    let mut ui = tall(&fixture.state);
    let bounds = on_screen_bounds(&mut ui, view_id);
    let over = Point::new(bounds.x + 10.0, bounds.y + 100.0);
    let above = Point::new(bounds.x + 10.0, bounds.y - 30.0);
    ui.point_at(above);
    let _ = ui.simulate([
        iced::Event::Mouse(mouse::Event::CursorMoved { position: above }),
        iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
        wheel(1.0),
    ]);
    ui.point_at(over);
    let _ = ui.simulate([
        iced::Event::Mouse(mouse::Event::CursorMoved { position: over }),
        wheel(-1.0),
    ]);
    let (wheels, _) = wheels_and_scrolls(ui.into_messages(), view_id);
    assert_eq!(wheels, 0);
}

// A touchpad reports physical pixels; the page scrolls by logical ones, and small moves
// add up instead of each rounding to nothing.
#[test]
fn touchpad_scrolling_is_scaled_and_keeps_its_remainder() {
    let (mut fixture, view_id) = with_widget();
    let _task = update(&mut fixture.state, Message::Rescaled(2.0));
    paint(&mut fixture.state, view_id, 1, 1, &[0, 0, 0, 255]);
    measured(&mut fixture.state, view_id, 2000);
    let mut ui = tall(&fixture.state);
    let bounds = ui.find(id(view_id)).unwrap().bounds();
    let at = Point::new(bounds.x + 10.0, bounds.y + 20.0);
    ui.point_at(at);
    let pixels = |x, y| {
        iced::Event::Mouse(mouse::Event::WheelScrolled {
            delta: mouse::ScrollDelta::Pixels { x, y },
        })
    };
    let _ = ui.simulate([pixels(0.0, -3.0), pixels(1.0, -0.6), wheel(1.0)]);
    let messages: Vec<Message> = ui.into_messages().collect();
    for message in messages {
        let _task = update(&mut fixture.state, message);
    }
    let wheels: Vec<WidgetInput> = fixture
        .host
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            WidgetCall::Input {
                input: input @ WidgetInput::Wheel { .. },
                ..
            } => Some(input),
            _ => None,
        })
        .collect();
    let (x, y) = (10.0, 20.0);
    assert_eq!(
        wheels,
        [
            // -3 physical pixels are -1.5 logical ones: -1 goes, -0.5 is kept.
            WidgetInput::Wheel {
                x,
                y,
                dx: 0.0,
                dy: -1.0,
                precise: true,
            },
            // 0.5 and -0.3 more make 0.5 and -0.8: nothing whole yet.
            // A notch is 40 pixels, with the -0.8 kept before it.
            WidgetInput::Wheel {
                x,
                y,
                dx: 0.0,
                dy: 39.0,
                precise: false,
            },
        ]
    );
}

#[test]
fn reopened_session_opens_view_from_persisted_page() {
    let (mut fixture, _view) = with_widget();
    let session = fixture.session.clone();
    report(&mut fixture.state, &session, result_arrives());
    let store = fixture.store.clone();
    drop(fixture);

    let (mut state, host) = reopened(&store, &session);

    let view_id = opened(&host).unwrap();
    assert_eq!(
        host.calls()[0],
        WidgetCall::Open {
            view: view_id,
            page: WidgetPage {
                html: "<p>PROJ-1</p>".into(),
                csp: content_security_policy(META),
                theme: WidgetTheme::Dark,
            },
        }
    );
    // The stored input and result reach the page.
    let _task = page_says(&mut state, view_id, INITIALIZED);
    let methods: Vec<Value> = posted(&host, view_id)
        .into_iter()
        .map(|post| post["method"].clone())
        .collect();
    assert_eq!(
        methods,
        [
            "ui/notifications/tool-input",
            "ui/notifications/tool-result"
        ]
    );
}

#[test]
fn restored_loading_widget_falls_back_to_text() {
    let mut fixture = on_screen();
    let session = fixture.session.clone();
    report(&mut fixture.state, &session, call(loading()));
    let store = fixture.store.clone();
    drop(fixture);

    let (state, host) = reopened(&store, &session);

    assert_eq!(opened(&host), None);
    let mut ui = simulator(view(&state));
    assert_eq!(shown(&mut ui, LOADING), 0);
    assert_eq!(shown(&mut ui, &unavailable(STILL_LOADING)), 1);
}

#[test]
fn closing_session_closes_its_views() {
    let (mut fixture, first) = with_widget();
    let closes = |host: &RecordingWidgetHost| -> HashSet<ViewId> {
        host.calls()
            .iter()
            .filter_map(|call| match call {
                WidgetCall::Close { view } => Some(*view),
                _ => None,
            })
            .collect()
    };

    // Another session shown closes the views of the one before.
    let project = fixture.state.app.tree().projects[0].id.clone();
    let other = fixture
        .state
        .app
        .new_session(project, partitur_core::Scope::Project)
        .unwrap();
    let _task = update(&mut fixture.state, Message::Tick);
    assert_eq!(fixture.state.app.current_session(), Some(other));
    assert_eq!(closes(&fixture.host), HashSet::from([first]));

    // Shown again, it opens a view of its own, which deleting the session closes.
    let session = fixture.session.clone();
    fixture.state.app.select_session(session.clone()).unwrap();
    let _task = update(&mut fixture.state, Message::Tick);
    let second = opened(&fixture.host).unwrap();
    assert_ne!(second, first);
    fixture.state.app.delete(session, &[]).unwrap();
    let _task = update(&mut fixture.state, Message::Tick);
    assert_eq!(closes(&fixture.host), HashSet::from([first, second]));
    // Events for a closed view change nothing.
    let calls = fixture.host.calls().len();
    let _task = page_says(&mut fixture.state, second, INITIALIZE);
    view_says(
        &mut fixture.state,
        second,
        WidgetViewMessage::Visible(false),
    );
    assert_eq!(fixture.host.calls().len(), calls);
}

// A frame, the pointer's look and pointer input arrive many times a second. None of them
// changes which widgets are read or laid out, so none brings the views or the transcript's
// window up to date: here the views would be hidden, and the window kept anew, if they did.
#[test]
fn frames_and_pointer_input_leave_views_and_window_alone() {
    let (mut fixture, view_id) = with_widget();
    fixture.state.tab = Tab::Projects;
    fixture.state.session.shown = None;
    let calls = fixture.host.calls().len();

    paint(&mut fixture.state, view_id, 1, 1, &[0, 0, 0, 255]);
    let _task = deliver_widget(
        &mut fixture.state,
        WidgetHostEvent::Cursor {
            view: view_id,
            cursor: WidgetCursor::Text,
        },
    );
    view_says(
        &mut fixture.state,
        view_id,
        WidgetViewMessage::Input(WidgetInput::Leave),
    );

    assert_eq!(
        fixture.host.calls()[calls..],
        [WidgetCall::Input {
            view: view_id,
            input: WidgetInput::Leave,
        }]
    );
    assert!(fixture.state.session.shown.is_none());
    assert!(
        fixture
            .state
            .widgets
            .view(&fixture.session, &call_id())
            .unwrap()
            .frame
            .is_some()
    );

    // Any other message does both.
    let _task = update(&mut fixture.state, Message::Tick);
    assert_eq!(
        fixture.host.calls().last(),
        Some(&WidgetCall::SetVisible {
            view: view_id,
            visible: false,
        })
    );
    assert!(fixture.state.session.shown.is_some());
}

/// Opens the viewer on the HTML page `html` and returns the page's view.
fn page_shown(fixture: &mut Plain, html: &str) -> ViewId {
    let _task = update(&mut fixture.state, Message::Show(Shown::Html(html.into())));
    opened(&fixture.host).unwrap()
}

#[test]
fn an_html_drawing_opens_a_page_view() {
    let mut fixture = plain_on(MemoryStore::new());
    let _task = update(&mut fixture.state, Message::SystemTheme(Mode::Light));

    let view_id = page_shown(&mut fixture, "<p>hi</p>");

    assert_eq!(
        fixture.host.calls().last(),
        Some(&WidgetCall::Open {
            view: view_id,
            page: WidgetPage {
                html: "<p>hi</p>".into(),
                csp: partitur_core::PAGE_POLICY.to_owned(),
                theme: WidgetTheme::Light,
            },
        })
    );
    assert!(matches!(fixture.state.viewer, Some(Viewer::Page(view)) if view == view_id));
    simulator(view(&fixture.state)).find("loading…").unwrap();

    // The engine's first picture shows at once.
    paint(&mut fixture.state, view_id, 2, 2, &[255; 16]);
    assert!(fixture.state.widgets.page().unwrap().frame.is_some());
    let mut ui = simulator(view(&fixture.state));
    assert!(ui.find("loading…").is_err());
    ui.find(Id::new("viewer-frame")).unwrap();
}

#[test]
fn the_page_view_fills_the_viewer() {
    let mut fixture = plain_on(MemoryStore::new());
    let _task = update(&mut fixture.state, Message::Rescaled(2.0));
    let view_id = page_shown(&mut fixture, "<p>hi</p>");
    let mut renderer = renderer();

    let mut cache = user_interface::Cache::default();
    for (size, (width, height)) in [
        (Size::new(1024.0, 768.0), (960, 659)),
        // The window was resized.
        (Size::new(800.0, 600.0), (736, 491)),
    ] {
        let (messages, next) = one_frame_at(&fixture.state, size, &mut renderer, cache);
        cache = next;
        for message in messages {
            let _task = update(&mut fixture.state, message);
        }
        assert_eq!(
            fixture.host.calls().last(),
            Some(&WidgetCall::Resize {
                view: view_id,
                width,
                height,
                scale: 2.0,
            })
        );
    }

    // A new scale factor resizes it at once.
    let _task = update(&mut fixture.state, Message::Rescaled(1.0));
    assert_eq!(
        fixture.host.calls().last(),
        Some(&WidgetCall::Resize {
            view: view_id,
            width: 736,
            height: 491,
            scale: 1.0,
        })
    );
}

#[test]
fn a_theme_change_reaches_the_page() {
    let mut fixture = plain_on(MemoryStore::new());
    let view_id = page_shown(&mut fixture, "<p>hi</p>");

    let _task = update(&mut fixture.state, Message::SystemTheme(Mode::Light));
    let _task = update(&mut fixture.state, Message::SystemTheme(Mode::Dark));

    let set: Vec<WidgetTheme> = fixture
        .host
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            WidgetCall::SetTheme { view, theme } if view == view_id => Some(theme),
            _ => None,
        })
        .collect();
    assert_eq!(set, [WidgetTheme::Light, WidgetTheme::Dark]);
    // A plain page has no bridge to tell.
    assert!(posted(&fixture.host, view_id).is_empty());
}

#[test]
fn a_link_in_the_page_opens_only_on_a_click() {
    let mut fixture = plain_on(MemoryStore::new());
    let view_id = page_shown(&mut fixture, "<p>hi</p>");
    let follows = |state: &mut State| {
        deliver_widget(
            state,
            WidgetHostEvent::OpenLink {
                view: view_id,
                url: "https://example.com/followed".into(),
            },
        )
        .units()
    };

    assert_eq!(follows(&mut fixture.state), 0);
    click(&mut fixture.state, view_id);
    assert_eq!(follows(&mut fixture.state), 1);
    assert_eq!(follows(&mut fixture.state), 0);

    // Only web links open.
    click(&mut fixture.state, view_id);
    let task = deliver_widget(
        &mut fixture.state,
        WidgetHostEvent::OpenLink {
            view: view_id,
            url: "file:///etc/passwd".into(),
        },
    );
    assert_eq!(task.units(), 0);

    // The page has no bridge: what it sends is dropped.
    assert_eq!(
        page_says(&mut fixture.state, view_id, INITIALIZE).units(),
        0
    );
    assert!(posted(&fixture.host, view_id).is_empty());
}

#[test]
fn pointer_and_wheel_reach_the_page_and_it_is_never_hidden() {
    let mut fixture = plain_on(MemoryStore::new());
    fixture.state.tab = Tab::Projects;
    let view_id = page_shown(&mut fixture, "<p>hi</p>");
    let calls = fixture.host.calls().len();

    view_says(
        &mut fixture.state,
        view_id,
        WidgetViewMessage::Input(WidgetInput::Move { x: 1.0, y: 2.0 }),
    );
    for _ in 0..2 {
        view_says(
            &mut fixture.state,
            view_id,
            WidgetViewMessage::Input(WidgetInput::Wheel {
                x: 1.0,
                y: 2.0,
                dx: 0.0,
                dy: 0.5,
                precise: true,
            }),
        );
    }
    let _task = deliver_widget(
        &mut fixture.state,
        WidgetHostEvent::Cursor {
            view: view_id,
            cursor: WidgetCursor::Pointer,
        },
    );
    view_says(
        &mut fixture.state,
        view_id,
        WidgetViewMessage::Visible(false),
    );
    let _task = update(&mut fixture.state, Message::Tick);

    assert_eq!(
        fixture.host.calls()[calls..],
        [
            WidgetCall::Input {
                view: view_id,
                input: WidgetInput::Move { x: 1.0, y: 2.0 },
            },
            WidgetCall::Input {
                view: view_id,
                input: WidgetInput::Wheel {
                    x: 1.0,
                    y: 2.0,
                    dx: 0.0,
                    dy: 1.0,
                    precise: true,
                },
            },
        ]
    );
    let page = fixture.state.widgets.page().unwrap();
    assert_eq!(page.cursor, WidgetCursor::Pointer);
    assert!(page.scrolls());
}

#[test]
fn a_page_the_engine_fails_says_why() {
    let mut fixture = plain_on(MemoryStore::new());
    let view_id = page_shown(&mut fixture, "<p>hi</p>");

    let _task = deliver_widget(
        &mut fixture.state,
        WidgetHostEvent::Failed {
            view: view_id,
            error: "the renderer crashed".into(),
        },
    );

    assert_eq!(
        fixture.host.calls().last(),
        Some(&WidgetCall::Close { view: view_id })
    );
    assert!(fixture.state.widgets.page().is_none());
    simulator(view(&fixture.state))
        .find("cannot show the drawing: the renderer crashed")
        .unwrap();

    // So does a command the engine refuses.
    let view_id = page_shown(&mut fixture, "<p>hi</p>");
    fixture.host.fail_next_call();
    view_says(
        &mut fixture.state,
        view_id,
        WidgetViewMessage::Input(WidgetInput::Leave),
    );
    assert_eq!(
        fixture.host.calls().last(),
        Some(&WidgetCall::Close { view: view_id })
    );
    assert!(matches!(&fixture.state.viewer, Some(Viewer::Failed(reason))
        if reason.starts_with("cannot show the drawing: ")));
}

/// The pages the engine was asked to open, with their views.
fn opens(host: &RecordingWidgetHost) -> Vec<(ViewId, String)> {
    host.calls()
        .into_iter()
        .filter_map(|call| match call {
            WidgetCall::Open { view, page } => Some((view, page.html)),
            _ => None,
        })
        .collect()
}

fn engine(state: &mut State, event: WidgetHostEvent) {
    let _task = deliver_widget(state, event);
}

fn stopped(error: &str) -> WidgetHostEvent {
    WidgetHostEvent::EngineStopped {
        error: error.into(),
    }
}

#[test]
fn a_lost_engine_forgets_every_view_without_closing_it() {
    let (mut fixture, view_id) = with_widget();
    assert_eq!(opens(&fixture.host), [(view_id, widget().html)]);
    let calls = fixture.host.calls().len();

    engine(&mut fixture.state, WidgetHostEvent::EngineLost);

    assert!(fixture.state.widgets.views.is_empty());
    assert!(fixture.state.widgets.calls.is_empty());
    let slot = WidgetSlot::Ready(widget());
    assert!(matches!(
        fixture
            .state
            .widgets
            .look(&fixture.session, &call_id(), &slot),
        Look::Pending(ENGINE_RESTARTING)
    ));
    simulator(view(&fixture.state))
        .find(ENGINE_RESTARTING)
        .unwrap();
    let _task = update(&mut fixture.state, Message::Tick);
    assert_eq!(fixture.host.calls().len(), calls);
    // Events of the view that is gone change nothing.
    let _task = page_says(&mut fixture.state, view_id, INITIALIZE);
    assert_eq!(fixture.host.calls().len(), calls);
}

#[test]
fn widgets_come_back_with_fresh_bridges_when_the_engine_is_back() {
    let (mut fixture, first) = with_widget();
    let session = fixture.session.clone();
    report(&mut fixture.state, &session, result_arrives());
    let _task = page_says(&mut fixture.state, first, INITIALIZED);
    assert_eq!(posted(&fixture.host, first).len(), 2);

    engine(&mut fixture.state, WidgetHostEvent::EngineLost);
    engine(&mut fixture.state, WidgetHostEvent::EngineBack);
    let _task = update(&mut fixture.state, Message::Tick);

    let opens = opens(&fixture.host);
    assert_eq!(opens.len(), 2);
    let (second, html) = opens[1].clone();
    assert_ne!(second, first);
    assert_eq!(html, widget().html);
    let _task = page_says(&mut fixture.state, second, INITIALIZED);
    let posts = posted(&fixture.host, second);
    assert_eq!(posts.len(), 2);
    assert_eq!(posts[0]["method"], "ui/notifications/tool-input");
    assert_eq!(posts[0]["params"]["arguments"]["issueKey"], "PROJ-1");
    assert_eq!(posts[1]["method"], "ui/notifications/tool-result");
    assert_eq!(posts[1]["params"]["content"][0]["text"], "PROJ-1 is open");
}

#[test]
fn a_session_shown_while_the_engine_restarts_opens_its_widgets_when_it_is_back() {
    let (mut fixture, _first) = with_widget();
    let project = fixture.state.app.tree().projects[0].id.clone();
    let _other = fixture
        .state
        .app
        .new_session(project, partitur_core::Scope::Project)
        .unwrap();
    let _task = update(&mut fixture.state, Message::Tick);
    let before = opens(&fixture.host).len();

    engine(&mut fixture.state, WidgetHostEvent::EngineLost);
    let session = fixture.session.clone();
    fixture.state.app.select_session(session).unwrap();
    let _task = update(&mut fixture.state, Message::Tick);
    assert_eq!(opens(&fixture.host).len(), before);

    engine(&mut fixture.state, WidgetHostEvent::EngineBack);
    let _task = update(&mut fixture.state, Message::Tick);
    assert_eq!(opens(&fixture.host).len(), before + 1);
    assert!(
        fixture
            .state
            .widgets
            .view(&fixture.session, &call_id())
            .is_some()
    );
}

#[test]
fn a_stopped_engine_leaves_every_widget_as_text_with_its_reason() {
    let (mut fixture, _view) = with_widget();
    let calls = fixture.host.calls().len();

    engine(&mut fixture.state, WidgetHostEvent::EngineLost);
    engine(
        &mut fixture.state,
        stopped("the widget engine crashed twice"),
    );

    let slot = WidgetSlot::Ready(widget());
    assert!(matches!(
        fixture
            .state
            .widgets
            .look(&fixture.session, &call_id(), &slot),
        Look::Unavailable("the widget engine crashed twice")
    ));
    simulator(view(&fixture.state))
        .find(unavailable("the widget engine crashed twice").as_str())
        .unwrap();
    let _task = update(&mut fixture.state, Message::Tick);
    assert_eq!(fixture.host.calls().len(), calls);
    // Nor does a page open in the viewer.
    let _task = update(
        &mut fixture.state,
        Message::Show(Shown::Html("<p>hi</p>".into())),
    );
    assert_eq!(fixture.host.calls().len(), calls);
    assert!(matches!(&fixture.state.viewer, Some(Viewer::Failed(reason))
        if reason == "cannot show the drawing: the widget engine crashed twice"));
}

#[test]
fn the_viewers_page_comes_back_with_the_engine() {
    let mut fixture = plain_on(MemoryStore::new());
    let first = page_shown(&mut fixture, "<p>hi</p>");
    assert_eq!(opens(&fixture.host), [(first, "<p>hi</p>".to_owned())]);
    let calls = fixture.host.calls().len();

    engine(&mut fixture.state, WidgetHostEvent::EngineLost);
    assert!(fixture.state.widgets.page().is_none());
    assert_eq!(fixture.host.calls().len(), calls);
    simulator(view(&fixture.state))
        .find(ENGINE_RESTARTING)
        .unwrap();

    engine(&mut fixture.state, WidgetHostEvent::EngineBack);
    let opens = opens(&fixture.host);
    assert_eq!(opens.len(), 2);
    let (second, html) = opens[1].clone();
    assert_ne!(second, first);
    assert_eq!(html, "<p>hi</p>");
    assert!(matches!(fixture.state.viewer, Some(Viewer::Page(view)) if view == second));
    assert_eq!(fixture.state.widgets.page().unwrap().id, second);
}

#[test]
fn a_page_shown_while_the_engine_restarts_opens_when_it_is_back() {
    let mut fixture = plain_on(MemoryStore::new());
    engine(&mut fixture.state, WidgetHostEvent::EngineLost);
    let _task = update(
        &mut fixture.state,
        Message::Show(Shown::Html("<p>hi</p>".into())),
    );
    assert!(opens(&fixture.host).is_empty());
    simulator(view(&fixture.state))
        .find(ENGINE_RESTARTING)
        .unwrap();

    engine(&mut fixture.state, WidgetHostEvent::EngineBack);
    let opened = opens(&fixture.host);
    assert_eq!(opened.len(), 1);
    let (view_id, _) = opened[0].clone();
    assert!(matches!(fixture.state.viewer, Some(Viewer::Page(view)) if view == view_id));

    // A page closed while the engine restarts stays closed.
    let _task = update(&mut fixture.state, Message::CloseViewer);
    engine(&mut fixture.state, WidgetHostEvent::EngineLost);
    engine(&mut fixture.state, WidgetHostEvent::EngineBack);
    assert_eq!(opens(&fixture.host).len(), 1);
}

#[test]
fn the_viewers_page_fails_when_the_engine_stops() {
    let mut fixture = plain_on(MemoryStore::new());
    let _view = page_shown(&mut fixture, "<p>hi</p>");
    let calls = fixture.host.calls().len();

    engine(&mut fixture.state, WidgetHostEvent::EngineLost);
    engine(
        &mut fixture.state,
        stopped("the widget engine crashed twice"),
    );

    assert!(matches!(&fixture.state.viewer, Some(Viewer::Failed(reason))
        if reason == "cannot show the drawing: the widget engine crashed twice"));
    assert!(fixture.state.widgets.page().is_none());
    // Nothing was closed: the engine is gone.
    assert_eq!(fixture.host.calls().len(), calls);
}

#[test]
fn failures_recorded_before_the_engine_was_lost_stay() {
    let mut fixture = on_screen();
    let session = fixture.session.clone();
    fixture.host.fail_next_call();
    report(
        &mut fixture.state,
        &session,
        call(WidgetSlot::Ready(widget())),
    );
    let refused = "widget host unavailable: recording widget host";

    engine(&mut fixture.state, WidgetHostEvent::EngineLost);
    let slot = WidgetSlot::Ready(widget());
    assert!(matches!(
        fixture.state.widgets.look(&session, &call_id(), &slot),
        Look::Unavailable(error) if error == refused
    ));
    engine(&mut fixture.state, WidgetHostEvent::EngineBack);
    let _task = update(&mut fixture.state, Message::Tick);

    assert_eq!(fixture.host.calls().len(), 1);
    simulator(view(&fixture.state))
        .find(unavailable(refused).as_str())
        .unwrap();
}

#[test]
fn a_stopped_engine_stays_stopped() {
    let (mut fixture, _view) = with_widget();
    let calls = fixture.host.calls().len();

    engine(
        &mut fixture.state,
        stopped("the widget engine crashed twice"),
    );
    engine(&mut fixture.state, WidgetHostEvent::EngineLost);
    let slot = WidgetSlot::Ready(widget());
    assert!(matches!(
        fixture
            .state
            .widgets
            .look(&fixture.session, &call_id(), &slot),
        Look::Unavailable("the widget engine crashed twice")
    ));
    engine(&mut fixture.state, WidgetHostEvent::EngineBack);
    let _task = update(&mut fixture.state, Message::Tick);

    assert_eq!(fixture.host.calls().len(), calls);
    assert!(matches!(
        fixture
            .state
            .widgets
            .look(&fixture.session, &call_id(), &slot),
        Look::Unavailable("the widget engine crashed twice")
    ));
}

#[test]
fn a_page_shown_while_the_engine_restarts_fails_when_it_stops() {
    let mut fixture = plain_on(MemoryStore::new());
    engine(&mut fixture.state, WidgetHostEvent::EngineLost);
    let _task = update(
        &mut fixture.state,
        Message::Show(Shown::Html("<p>hi</p>".into())),
    );

    engine(
        &mut fixture.state,
        stopped("the widget engine crashed twice"),
    );

    assert!(matches!(&fixture.state.viewer, Some(Viewer::Failed(reason))
        if reason == "cannot show the drawing: the widget engine crashed twice"));
    assert!(fixture.host.calls().is_empty());
}
