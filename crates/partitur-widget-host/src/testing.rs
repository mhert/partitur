//! Stand-ins for the widget port, for tests in this and other crates. Available with the
//! `testing` cargo feature.
//!
//! [`RecordingWidgetHost`] records every command it is given as a [`WidgetCall`] and runs none;
//! a test can make a command fail. [`premultiplied`] makes the [`Picture`] a widget engine would
//! paint for pixels given in RGBA.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::bridge::WidgetTheme;
use crate::host::{Picture, ViewId, WidgetHost, WidgetHostError, WidgetInput, WidgetPage};

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One command received by a [`RecordingWidgetHost`], mirroring the [`WidgetHost`] methods.
#[derive(Debug, Clone, PartialEq)]
pub enum WidgetCall {
    /// [`WidgetHost::open`].
    Open {
        /// The view.
        view: ViewId,
        /// The page to show.
        page: WidgetPage,
    },
    /// [`WidgetHost::post`].
    Post {
        /// The view.
        view: ViewId,
        /// The message, as JSON text.
        json: String,
    },
    /// [`WidgetHost::resize`].
    Resize {
        /// The view.
        view: ViewId,
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
        /// The device pixel ratio.
        scale: f32,
    },
    /// [`WidgetHost::set_visible`].
    SetVisible {
        /// The view.
        view: ViewId,
        /// Whether it is shown.
        visible: bool,
    },
    /// [`WidgetHost::input`].
    Input {
        /// The view.
        view: ViewId,
        /// The pointer event.
        input: WidgetInput,
    },
    /// [`WidgetHost::set_theme`].
    SetTheme {
        /// The view.
        view: ViewId,
        /// The color scheme its page follows from now on.
        theme: WidgetTheme,
    },
    /// [`WidgetHost::close`].
    Close {
        /// The view.
        view: ViewId,
    },
}

#[derive(Debug, Default)]
struct WidgetRecording {
    calls: Vec<WidgetCall>,
    /// The error a command fails with, after how many more succeed.
    fail_next: Option<(usize, WidgetHostError)>,
}

/// A [`WidgetHost`] that records every command instead of running it.
///
/// Clones share the same recording.
#[derive(Debug, Clone, Default)]
pub struct RecordingWidgetHost {
    state: Arc<Mutex<WidgetRecording>>,
}

impl RecordingWidgetHost {
    /// Creates a host with no recorded calls.
    pub fn new() -> Self {
        Self::default()
    }

    /// Every command received so far, oldest first, including ones that were made to fail.
    pub fn calls(&self) -> Vec<WidgetCall> {
        locked(&self.state).calls.clone()
    }

    /// Makes the next command return [`WidgetHostError::Unavailable`]; later ones succeed again.
    pub fn fail_next_call(&self) {
        self.fail_next_call_with(WidgetHostError::Unavailable("recording widget host".into()));
    }

    /// Makes the next command return `error`; later ones succeed again.
    pub fn fail_next_call_with(&self, error: WidgetHostError) {
        locked(&self.state).fail_next = Some((0, error));
    }

    /// Lets the next `calls` commands succeed and makes the one after them return
    /// [`WidgetHostError::Unavailable`]; later ones succeed again.
    pub fn fail_call_after(&self, calls: usize) {
        let error = WidgetHostError::Unavailable("recording widget host".into());
        locked(&self.state).fail_next = Some((calls, error));
    }

    fn record(&self, call: WidgetCall) -> Result<(), WidgetHostError> {
        let mut state = locked(&self.state);
        state.calls.push(call);
        match state.fail_next.take() {
            Some((0, error)) => Err(error),
            Some((left, error)) => {
                state.fail_next = Some((left - 1, error));
                Ok(())
            }
            None => Ok(()),
        }
    }
}

impl WidgetHost for RecordingWidgetHost {
    fn open(&self, view: ViewId, page: WidgetPage) -> Result<(), WidgetHostError> {
        self.record(WidgetCall::Open { view, page })
    }

    fn post(&self, view: ViewId, json: String) -> Result<(), WidgetHostError> {
        self.record(WidgetCall::Post { view, json })
    }

    fn resize(
        &self,
        view: ViewId,
        width: u32,
        height: u32,
        scale: f32,
    ) -> Result<(), WidgetHostError> {
        self.record(WidgetCall::Resize {
            view,
            width,
            height,
            scale,
        })
    }

    fn set_visible(&self, view: ViewId, visible: bool) -> Result<(), WidgetHostError> {
        self.record(WidgetCall::SetVisible { view, visible })
    }

    fn input(&self, view: ViewId, input: WidgetInput) -> Result<(), WidgetHostError> {
        self.record(WidgetCall::Input { view, input })
    }

    fn set_theme(&self, view: ViewId, theme: WidgetTheme) -> Result<(), WidgetHostError> {
        self.record(WidgetCall::SetTheme { view, theme })
    }

    fn close(&self, view: ViewId) -> Result<(), WidgetHostError> {
        self.record(WidgetCall::Close { view })
    }
}

/// The [`Picture`] a widget engine paints for the `width` by `height` pixels `rgba`, given in
/// RGBA with straight alpha: in BGRA with premultiplied alpha, each channel rounded to the
/// nearest.
pub fn premultiplied(width: u32, height: u32, rgba: &[u8]) -> Picture {
    let premultiply = |channel: u8, alpha: u8| {
        u8::try_from((u16::from(channel) * u16::from(alpha) + 127) / 255).unwrap_or(u8::MAX)
    };
    let mut bgra = Vec::with_capacity(rgba.len());
    for pixel in rgba.chunks_exact(4) {
        if let &[r, g, b, a] = pixel {
            bgra.extend_from_slice(&[premultiply(b, a), premultiply(g, a), premultiply(r, a), a]);
        }
    }
    Picture {
        width,
        height,
        bgra,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premultiplied_pictures_are_bgra_with_their_colour_times_alpha() {
        let picture = premultiplied(2, 1, &[10, 20, 30, 255, 255, 100, 0, 128, 9]);
        assert_eq!((picture.width, picture.height), (2, 1));
        assert_eq!(picture.bgra, [30, 20, 10, 255, 0, 50, 128, 128]);
        assert_eq!(picture.to_rgba(), [10, 20, 30, 255, 255, 100, 0, 128]);
    }
}
