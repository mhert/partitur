//! The controls that pick a session's settings besides its branch, shared by the new-session
//! sheet and the edit form of a child on the card of a proposed split or session: the framed
//! pick list and the segments of the `Review` switch.
//!
//! A framed pick list is a [pick list](pick_list) of the picker's width in the window colour
//! inside a one-pixel outline that stands out under the pointer and while its menu is open,
//! with the chevron of [`with_chevron_inset`] in place of a handle of its own. Its menu has
//! the look of every menu of the window. The `Review` switch offers `None`, `After each unit`
//! and `At the end`, each segment disabled where the session cannot be reviewed.

use iced::Element;
use iced::widget::{PickList, pick_list};
use partitur_core::ReviewMode;

use crate::app::Message;
use crate::branch_controls::{PICKER_PADDING, PICKER_WIDTH, framed_picker};
use crate::controls::with_chevron_inset;
use crate::style;

/// The framed pick list over `options` with `current` selected that sends `on_select` with
/// the option picked; it is as wide as a picker until its width is set otherwise. Lay it out
/// with [`with_frame_chevron`].
pub(crate) fn framed_list<'a, T>(
    options: Vec<T>,
    current: Option<T>,
    on_select: impl Fn(T) -> Message + 'a,
) -> PickList<'a, T, Vec<T>, T, Message>
where
    T: ToString + PartialEq + Clone + 'a,
{
    pick_list(current, options, T::to_string)
        .on_select(on_select)
        .width(PICKER_WIDTH)
        .padding(PICKER_PADDING)
        .handle(pick_list::Handle::None)
        .style(framed_picker)
        .menu_style(style::menu)
}

/// The framed pick list `picker` with its chevron inside the frame.
pub(crate) fn with_frame_chevron<'a>(
    picker: impl iced::widget::Widget<Message> + 'a,
) -> Element<'a, Message> {
    with_chevron_inset(picker, PICKER_PADDING[1])
}

/// The segments of the `Review` switch, in their order, each with its label and disabled
/// unless the session can be reviewed (`offered`).
pub(crate) fn review_segments(offered: bool) -> [(ReviewMode, &'static str, bool); 3] {
    [ReviewMode::None, ReviewMode::EachUnit, ReviewMode::AtEnd]
        .map(|mode| (mode, mode.label(), !offered))
}
