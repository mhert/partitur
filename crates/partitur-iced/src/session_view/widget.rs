//! The MCP App widget under a tool call: the engine's last frame of the widget's view, a row
//! that says it is loading, or a muted line that says why it is not shown.
//!
//! The frame is drawn pixel for pixel from the top-left corner of the view's place
//! ([`frame_view`]), since the engine paints it at the window's scale factor: a place in the
//! view `x` by `y` logical pixels from that corner is the picture's pixel `x` and `y` times the
//! scale factor, which is the place the pointer's input is handed over at.
//!
//! The widget sits in a frame like the tool call's row above it: the same border, corners and
//! padding, on the same panel, in either theme. Inside it the view fills the width at the
//! view's height; the width the view is told, and every place of the pointer it is handed,
//! are those of the inside, without the border and the padding. Until the page reports its
//! height ([`View::sized`]) the view shows nothing and takes no room, not even the gap under
//! the row, yet it is laid out as wide as the inside of a frame and counts as in the viewport
//! with the last line of the row above it, so that the page is told its width and keeps
//! painting until it says how tall it is. Until the engine paints the first frame of a view
//! that has its height, a pending row of that height stands in the view's place, framed
//! alike. The line that says why a widget is not shown has no frame. The view reports the
//! width it is laid out at with the window's scale factor, and whether it is in the viewport,
//! each time that changes. It is in the viewport while any part of it is, also when it is
//! taller than the viewport and sticks out at both ends; iced's sensor, which looks only at two
//! corners, would count it out of sight then and stop its painting. Over the view, the pointer's moves,
//! presses, releases and wheel turns go to the view with the pointer's place in it, and the
//! pointer leaving it as well. A press, its release and a wheel turn are taken there: the
//! wheel scrolls the widget, not the transcript, so the widget stays under the pointer. That
//! holds only for a widget whose page can scroll ([`View::scrolls`]): over one whose page fits
//! its view the wheel is left to the transcript, as a browser hands the scroll of a frame that
//! cannot scroll on to the page around it, and nothing below is done for it. A
//! wheel's notch is 40 pixels; a touchpad's amounts, which come in physical pixels, are
//! divided by the scale factor and go as precise. Nothing reaches the widget from the
//! keyboard: widgets are read-only. Over the view the pointer takes the look the page last
//! asked for, such as the hand over a link or the I-beam over text.
//!
//! The viewer draws its page view with the same picture ([`page`]): it fills the space the
//! viewer gives it, without a frame, and reports that whole size, width and height, each time
//! it changes. The pointer and the wheel over it go to the page as over a widget whose page
//! can scroll.
//!
//! iced's scrollable keeps the wheel to itself once it has scrolled, until the wheel rests for
//! a moment or the pointer moves on a while later, and gives its content none of it meanwhile.
//! Scrolling the transcript until a widget is under the pointer and turning on would then
//! scroll past the widget. So the transcript sits in [`wheel_to_widgets`], which looks, before
//! each turn of the wheel, whether the pointer is over one of its frames whose page can scroll: it walks the frames
//! where they are laid out at that moment, with the pointer where it is then, moved by the
//! scrolling of the scrollables around each frame. It does not rely on what a frame saw last,
//! since a frame the transcript scrolls under a resting pointer may have seen nothing since:
//! the pointer did not move, and the turns stayed with the scrollable. When the pointer is
//! over one, the scrollable is first handed the release of a mouse button no device has, which
//! ends its hold the way a real release does, and then the turn, which it passes on to the
//! frame. Nothing in the transcript acts on that button. Asking the frames, instead of always
//! ending the hold, keeps it everywhere else: elsewhere the wheel scrolls the transcript on,
//! also over the rows that scroll sideways. While a mouse button is held, as when text is
//! selected or the scrollbar dragged, the hold is left alone. Patching iced's scrollable, the
//! other way, would mean keeping a copy of it.

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree, operation, tree};
use iced::advanced::{Clipboard, Shell, Widget, renderer};
use iced::widget::{Space, container, sensor, text};
use iced::{
    Element, Event, Length, Padding, Point, Rectangle, Renderer, Size, Theme, Vector, mouse,
    overlay, window,
};
use partitur_core::widget_host::{ViewId, WidgetCursor, WidgetInput};
use partitur_core::{Entry, SessionId};

use super::entries;
use crate::app::Message;
use crate::frame_view::{Frame, frame_view};
use crate::widgets::{LOADING, Look, View, WidgetViewMessage, Widgets, id};
use crate::{style, theme};

/// The space between a tool call's row and its widget.
const GAP: f32 = 6.0;

/// How many pixels the wheel scrolls per line.
const LINE_SCROLL: f32 = 40.0;

/// What shows under the tool call `call` of `session` for its widget, if it has one.
pub(super) fn below<'a>(
    widgets: &'a Widgets,
    session: &SessionId,
    call: &'a Entry,
) -> Option<Element<'a, Message>> {
    let Entry::ToolCall {
        id: call,
        widget: Some(slot),
        ..
    } = call
    else {
        return None;
    };
    let below = match widgets.look(session, call, slot) {
        Look::Pending(line) => entries::panel(pending(line, Length::Shrink)),
        Look::Unavailable(error) => container(
            text(format!("Widget unavailable: {error}"))
                .size(theme::SMALL)
                .style(style::muted),
        )
        .padding([0, 12])
        .into(),
        Look::View(view) if !view.sized() => return Some(unmeasured(view, widgets.scale())),
        Look::View(view) => shown(view, widgets.scale()),
    };
    Some(container(below).padding(Padding::ZERO.top(GAP)).into())
}

/// The open `view` whose page has not reported a height yet, in a window of the scale factor
/// `scale`: nothing to see and no room taken, not even the gap under the row, but as wide as
/// the inside of a frame, so that it reports the width the page is laid out at, and in the
/// viewport where its row ends, so that the page keeps painting.
fn unmeasured(view: &View, scale: f32) -> Element<'_, Message> {
    let at = view.id;
    let sized = sensor(Space::new().width(Length::Fill).height(0))
        .key(at)
        .on_resize(move |size: Size| {
            Message::WidgetView(
                at,
                WidgetViewMessage::Sized {
                    width: size.width,
                    scale,
                },
            )
        });
    let visible = Element::new(InSight {
        content: sized.into(),
        view: at,
    });
    container(visible)
        .id(id(at))
        .padding([0, 12])
        .width(Length::Fill)
        .into()
}

/// The words `line` that say the widget is loading, or why it waits, `height` tall, for the
/// inside of its frame.
fn pending<'a>(line: &'static str, height: Length) -> Element<'a, Message> {
    container(text(line).size(theme::SMALL).style(style::muted))
        .width(Length::Fill)
        .height(height)
        .center_y(height)
        .into()
}

/// The open `view` in a window of the scale factor `scale`, in its frame: its last picture,
/// or the pending row until there is one, reporting its width inside the frame and whether
/// it is in the viewport.
fn shown(view: &View, scale: f32) -> Element<'_, Message> {
    let height = Length::Fixed(f32::from(view.height));
    let at = view.id;
    let content = match &view.frame {
        Some(frame) => surface(view, frame, scale, height),
        None => pending(LOADING, height),
    };
    let message = move |message| Message::WidgetView(at, message);
    // Without `on_show` a sensor reports every size it is laid out at, wherever it is.
    let sized = sensor(content).key(at).on_resize(move |size: Size| {
        message(WidgetViewMessage::Sized {
            width: size.width,
            scale,
        })
    });
    let visible = Element::new(InSight {
        content: sized.into(),
        view: at,
    });
    entries::panel(container(visible).id(id(at)).width(Length::Fill))
}

/// The viewer's page `view` in a window of the scale factor `scale`: its last picture, which
/// takes the pointer and the wheel like a widget in the transcript, or `waiting` until there is
/// one, filling the space it is given and reporting that size. It has no frame of its own and
/// is never out of sight while the viewer shows it.
pub(crate) fn page<'a>(
    view: &'a View,
    scale: f32,
    waiting: Element<'a, Message>,
) -> Element<'a, Message> {
    let at = view.id;
    let content = match &view.frame {
        Some(frame) => surface(view, frame, scale, Length::Fill),
        None => waiting,
    };
    sensor(content)
        .key(at)
        .on_resize(move |size: Size| {
            Message::WidgetView(
                at,
                WidgetViewMessage::Filled {
                    width: size.width,
                    height: size.height,
                    scale,
                },
            )
        })
        .into()
}

/// The picture `frame` of `view`, filling the width at `height` and drawn pixel for pixel from
/// its top-left corner ([`frame_view`]), which hands the pointer's input over it to the view.
fn surface<'a>(view: &View, frame: &Frame, scale: f32, height: Length) -> Element<'a, Message> {
    Element::from(Surface {
        content: frame_view(frame, scale, Length::Fill, height),
        view: view.id,
        cursor: view.cursor,
        scale,
        scrolls: view.scrolls(),
    })
}

/// A view that reports, at each redraw, when it came into the viewport or left it: when any
/// part of it is in sight, and when none is any more.
struct InSight<'a> {
    /// The view.
    content: Element<'a, Message>,
    /// The view that reports.
    view: ViewId,
}

/// Whether the [`InSight`] of a view was in sight at the last redraw, if it was seen yet.
#[derive(Default)]
struct Sighted(Option<(ViewId, bool)>);

impl Widget<Message, Theme, Renderer> for InSight<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Sighted>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Sighted::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        match tree.children.first_mut() {
            Some(child) => self.content.as_widget_mut().layout(child, renderer, limits),
            None => layout::Node::new(Size::ZERO),
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if let Some(child) = tree.children.first() {
            self.content
                .as_widget()
                .draw(child, renderer, theme, style, layout, cursor, viewport);
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        tree.children
            .first()
            .map_or(mouse::Interaction::None, |child| {
                self.content
                    .as_widget()
                    .mouse_interaction(child, layout, cursor, viewport, renderer)
            })
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        if let Some(child) = tree.children.first_mut() {
            self.content
                .as_widget_mut()
                .operate(child, layout, renderer, operation);
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if let Event::Window(window::Event::RedrawRequested(_)) = event {
            let sighted = &mut tree.state.downcast_mut::<Sighted>().0;
            // A view with no room yet is in sight with the last line of the row above it,
            // since nothing with no height intersects anything.
            let bounds = layout.bounds();
            let seen = if bounds.height < 1.0 {
                Rectangle {
                    y: bounds.y - 1.0,
                    height: 1.0,
                    ..bounds
                }
            } else {
                bounds
            };
            let in_sight = seen.intersects(viewport);
            // Another view in this place starts unseen, and is reported once it is in sight.
            let before = sighted
                .filter(|(view, _)| *view == self.view)
                .map(|(_, seen)| seen);
            if before.unwrap_or(false) != in_sight {
                shell.publish(Message::WidgetView(
                    self.view,
                    WidgetViewMessage::Visible(in_sight),
                ));
            }
            *sighted = Some((self.view, in_sight));
        }
        if let Some(child) = tree.children.first_mut() {
            self.content.as_widget_mut().update(
                child, event, layout, cursor, renderer, clipboard, shell, viewport,
            );
        }
    }
}

/// The pointer's look the window shows for the look `cursor` a page asks for.
fn interaction(cursor: WidgetCursor) -> mouse::Interaction {
    match cursor {
        WidgetCursor::Default => mouse::Interaction::Idle,
        WidgetCursor::Pointer => mouse::Interaction::Pointer,
        WidgetCursor::Text => mouse::Interaction::Text,
        WidgetCursor::Grab => mouse::Interaction::Grab,
        WidgetCursor::Grabbing => mouse::Interaction::Grabbing,
        WidgetCursor::NotAllowed => mouse::Interaction::NotAllowed,
        WidgetCursor::ResizeHorizontal => mouse::Interaction::ResizingHorizontally,
        WidgetCursor::ResizeVertical => mouse::Interaction::ResizingVertically,
        WidgetCursor::Crosshair => mouse::Interaction::Crosshair,
    }
}

/// The number the engine knows `button` by: 0 for the left button, 1 for the middle one
/// and 2 for the right one. The other buttons do not reach widgets.
fn button_number(button: mouse::Button) -> Option<u8> {
    match button {
        mouse::Button::Left => Some(0),
        mouse::Button::Middle => Some(1),
        mouse::Button::Right => Some(2),
        mouse::Button::Back | mouse::Button::Forward | mouse::Button::Other(_) => None,
    }
}

/// A view's frame that hands the pointer's input over it to the view, as
/// [`WidgetInput`]s at the pointer's place in the frame.
struct Surface<'a> {
    /// The frame.
    content: Element<'a, Message>,
    /// The view the input goes to.
    view: ViewId,
    /// The pointer's look the page asks for.
    cursor: WidgetCursor,
    /// The window's scale factor.
    scale: f32,
    /// Whether the page can scroll in the view, and so takes the wheel.
    scrolls: bool,
}

/// Where the pointer is for a [`Surface`], and whether its page takes the wheel.
#[derive(Default)]
struct Pointer {
    /// Whether the pointer was over the frame when it last moved.
    hovered: bool,
    /// Whether the page can scroll, as of the last walk of the frames.
    scrolls: bool,
}

impl Widget<Message, Theme, Renderer> for Surface<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Pointer>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Pointer::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        match tree.children.first_mut() {
            Some(child) => self.content.as_widget_mut().layout(child, renderer, limits),
            None => layout::Node::new(Size::ZERO),
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if let Some(child) = tree.children.first() {
            self.content
                .as_widget()
                .draw(child, renderer, theme, style, layout, cursor, viewport);
        }
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &Renderer,
    ) -> mouse::Interaction {
        if cursor.is_over(layout.bounds()) {
            interaction(self.cursor)
        } else {
            mouse::Interaction::None
        }
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        let pointer = tree.state.downcast_mut::<Pointer>();
        pointer.scrolls = self.scrolls;
        operation.custom(None, layout.bounds(), pointer);
        if let Some(child) = tree.children.first_mut() {
            self.content
                .as_widget_mut()
                .operate(child, layout, renderer, operation);
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let at = cursor.position_in(layout.bounds());
        let pointer = tree.state.downcast_mut::<Pointer>();
        let Event::Mouse(event) = event else {
            return;
        };
        let input = match (*event, at) {
            (mouse::Event::CursorMoved { .. }, Some(at)) => {
                pointer.hovered = true;
                WidgetInput::Move { x: at.x, y: at.y }
            }
            (mouse::Event::CursorMoved { .. } | mouse::Event::CursorLeft, None)
                if pointer.hovered =>
            {
                pointer.hovered = false;
                WidgetInput::Leave
            }
            (mouse::Event::ButtonPressed(button), Some(at)) => {
                let Some(button) = button_number(button) else {
                    return;
                };
                shell.capture_event();
                WidgetInput::Press {
                    x: at.x,
                    y: at.y,
                    button,
                }
            }
            (mouse::Event::ButtonReleased(button), Some(at)) => {
                let Some(button) = button_number(button) else {
                    return;
                };
                shell.capture_event();
                WidgetInput::Release {
                    x: at.x,
                    y: at.y,
                    button,
                }
            }
            // A page that cannot scroll leaves the wheel to the transcript.
            (mouse::Event::WheelScrolled { delta }, Some(at)) if self.scrolls => {
                let Vector { x: dx, y: dy } = match delta {
                    mouse::ScrollDelta::Lines { x, y } => Vector::new(x, y) * LINE_SCROLL,
                    mouse::ScrollDelta::Pixels { x, y } => Vector::new(x, y) * (1.0 / self.scale),
                };
                shell.capture_event();
                WidgetInput::Wheel {
                    x: at.x,
                    y: at.y,
                    dx,
                    dy,
                    precise: matches!(delta, mouse::ScrollDelta::Pixels { .. }),
                }
            }
            _ => return,
        };
        shell.publish(Message::WidgetView(
            self.view,
            WidgetViewMessage::Input(input),
        ));
    }
}

impl<'a> From<Surface<'a>> for Element<'a, Message> {
    fn from(surface: Surface<'a>) -> Self {
        Element::new(surface)
    }
}

/// `transcript`, the scrollable of the transcript, with the wheel over a widget's frame handed
/// to the frame at once; see the module documentation.
pub(super) fn wheel_to_widgets(transcript: Element<'_, Message>) -> Element<'_, Message> {
    Element::new(WheelToWidgets {
        content: transcript,
    })
}

/// The wrapper [`wheel_to_widgets`] puts around the transcript.
struct WheelToWidgets<'a> {
    content: Element<'a, Message>,
}

/// The mouse buttons held, as the [`WheelToWidgets`] saw them go down and up.
#[derive(Default)]
struct Held(Vec<mouse::Button>);

/// The release of a button no mouse has, which ends a scrollable's hold on the wheel.
const NO_BUTTON: Event = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Other(u16::MAX)));

/// Finds whether the pointer is over a [`Surface`] whose page can scroll, from where the
/// pointer is now and where each frame is laid out now.
struct PointerOverFrame {
    /// The pointer as the widgets walked now see it, moved by the scrolling of every
    /// scrollable around them, or `None` once it is outside one of those.
    pointer: Option<Point>,
    /// Where the pointer is for the content of the scrollable just met, until that content is
    /// walked.
    scrolled: Scrolled,
    /// Whether the pointer is over a frame whose page can scroll.
    over: bool,
}

/// Where the pointer is for the content a [`PointerOverFrame`] walks next.
enum Scrolled {
    /// Where it is for the widget around the content: no scrollable was met.
    No,
    /// There, moved by the scrolling of the scrollable just met, or `None` when the pointer
    /// is outside it.
    To(Option<Point>),
}

impl PointerOverFrame {
    /// The operation for the pointer at `pointer`, in the coordinates of the widget it walks.
    fn at(pointer: Point) -> Self {
        Self {
            pointer: Some(pointer),
            scrolled: Scrolled::No,
            over: false,
        }
    }
}

impl Operation for PointerOverFrame {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        let outside = self.pointer;
        if let Scrolled::To(inside) = std::mem::replace(&mut self.scrolled, Scrolled::No) {
            self.pointer = inside;
        }
        operate(self);
        self.pointer = outside;
    }

    fn scrollable(
        &mut self,
        _id: Option<&iced::widget::Id>,
        bounds: Rectangle,
        _content_bounds: Rectangle,
        translation: Vector,
        _state: &mut dyn operation::Scrollable,
    ) {
        // A scrollable hands its content the pointer moved by its scrolling, and none when
        // the pointer is outside it, as it does with the events.
        self.scrolled = Scrolled::To(
            self.pointer
                .filter(|pointer| bounds.contains(*pointer))
                .map(|pointer| pointer + translation),
        );
    }

    fn custom(
        &mut self,
        _id: Option<&iced::widget::Id>,
        bounds: Rectangle,
        state: &mut dyn std::any::Any,
    ) {
        let scrolls = state
            .downcast_ref::<Pointer>()
            .is_some_and(|pointer| pointer.scrolls);
        if scrolls && self.pointer.is_some_and(|pointer| bounds.contains(pointer)) {
            self.over = true;
        }
    }

    fn finish(&self) -> operation::Outcome<()> {
        operation::Outcome::None
    }
}

impl Widget<Message, Theme, Renderer> for WheelToWidgets<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Held>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Held::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        match tree.children.first_mut() {
            Some(child) => self.content.as_widget_mut().layout(child, renderer, limits),
            None => layout::Node::new(Size::ZERO),
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if let Some(child) = tree.children.first() {
            self.content
                .as_widget()
                .draw(child, renderer, theme, style, layout, cursor, viewport);
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        tree.children
            .first()
            .map_or(mouse::Interaction::None, |child| {
                self.content
                    .as_widget()
                    .mouse_interaction(child, layout, cursor, viewport, renderer)
            })
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        if let Some(child) = tree.children.first_mut() {
            self.content
                .as_widget_mut()
                .operate(child, layout, renderer, operation);
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let held = &mut tree.state.downcast_mut::<Held>().0;
        let mut wheel_to_frame = false;
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(button)) if !held.contains(button) => {
                held.push(*button);
            }
            Event::Mouse(mouse::Event::ButtonReleased(button)) => {
                held.retain(|other| other != button);
            }
            Event::Mouse(mouse::Event::WheelScrolled { .. }) => wheel_to_frame = held.is_empty(),
            _ => {}
        }
        let Some(child) = tree.children.first_mut() else {
            return;
        };
        if let Some(pointer) = cursor.position().filter(|_| wheel_to_frame) {
            let mut over = PointerOverFrame::at(pointer);
            self.content
                .as_widget_mut()
                .operate(child, layout, renderer, &mut over);
            if over.over {
                // Nothing in the transcript acts on this release, so nothing it says is kept.
                let mut said = Vec::new();
                self.content.as_widget_mut().update(
                    child,
                    &NO_BUTTON,
                    layout,
                    cursor,
                    renderer,
                    clipboard,
                    &mut Shell::new(&mut said),
                    viewport,
                );
            }
        }
        self.content.as_widget_mut().update(
            child, event, layout, cursor, renderer, clipboard, shell, viewport,
        );
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        let child = tree.children.first_mut()?;
        self.content
            .as_widget_mut()
            .overlay(child, layout, renderer, viewport, translation)
    }
}
