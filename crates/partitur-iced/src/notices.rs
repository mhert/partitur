//! The window's side of the desktop notifications. The window's focus is handed to the core,
//! which shows a session's notice only while the window lacks it. After every update that can
//! change a session the core compares the sessions with what it last saw and posts or
//! withdraws their notices; when it showed one, the desktop is asked to draw the user's
//! attention to the window, as the taskbar or the dock does it. A click on a notice opens the
//! session the core names for it, as picking it in the tree would, and raises the window; a
//! click for a session that is no longer in the tree only raises the window. On Linux every
//! click first hands its activation token, or the lack of one, to winit, which on Wayland
//! raises the window only with such a token; without one the window stays where it is there,
//! and the taskbar's attention request remains. Every failure to
//! show notices is logged; the first in a run also shows in the error bar, and later ones do
//! not. A click on the notice of a newer release does what the pill's label does and raises the
//! window.

use iced::Task;
use iced::window::{self, UserAttention};
use partitur_core::{NoticeKey, NotifierEvent, NotifierOutcome, SessionId};

use crate::app::{Message, State};
use crate::{projects_view, updates};

/// Applies a [`Message::Focus`], which the core records, or a [`Message::Notifier`]; any other
/// message does nothing here.
pub(crate) fn update(state: &mut State, message: Message) -> Task<Message> {
    match message {
        Message::Focus(focused) => {
            state.app.set_window_focused(focused);
            Task::none()
        }
        Message::Notifier(event) => notifier_event(state, event),
        _ => Task::none(),
    }
}

/// Does what the notifier reported, as the module describes.
fn notifier_event(state: &mut State, event: NotifierEvent) -> Task<Message> {
    if let NotifierEvent::Failed(error) = &event {
        tracing::warn!(%error, "a desktop notification failed");
    }
    match state.app.apply_notifier_event(event) {
        NotifierOutcome::Clicked { key, token } => {
            hand_focus_token(token);
            match key {
                NoticeKey::Session(notified) => open(state, &notified),
                NoticeKey::Update => updates::clicked(state),
            }
        }
        NotifierOutcome::Report(error) => {
            state.error = Some(error);
            Task::none()
        }
        NotifierOutcome::Nothing => Task::none(),
    }
}

/// Hands a click's activation token to winit before the click's `gain_focus` runs. On Wayland,
/// winit's `focus_window` can raise the window only with a token that stems from the user's
/// click, and the vendored winit (`vendor/README.md`) takes it from here, once. Every click
/// overwrites the token, so a click without one leaves none behind for a later, unrelated
/// `gain_focus`. It only stores the text and returns at once.
#[cfg(target_os = "linux")]
fn hand_focus_token(token: Option<String>) {
    winit::platform::wayland::set_focus_token(token);
}

/// Other platforms raise the window without a token.
#[cfg(not(target_os = "linux"))]
fn hand_focus_token(_token: Option<String>) {}

/// Opens the session a click on the notice of `notified` is for, if it is still in the tree,
/// and raises the window.
fn open(state: &mut State, notified: &SessionId) -> Task<Message> {
    let session = state.app.session_to_open(notified);
    let opened = if state.app.tree().ancestors(&session).is_some() {
        projects_view::select(state, session)
    } else {
        Task::none()
    };
    Task::batch([opened, window::latest().and_then(window::gain_focus)])
}

/// Brings the sessions' notices up to date after an update, and asks for the user's attention
/// when a notice was shown.
pub(crate) fn sync(state: &mut State) -> Task<Message> {
    state.app.sync_notifications();
    if state.app.take_attention_request() {
        window::latest()
            .and_then(|id| window::request_user_attention(id, Some(UserAttention::Informational)))
    } else {
        Task::none()
    }
}
