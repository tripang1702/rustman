//! Widget constructors that apply the active font preset.
//!
//! Iced's `default_font` is fixed when the renderer starts, so widgets that
//! don't request a font explicitly would keep the launch preset after the
//! user switches Appearance → Font. These wrappers set the active preset
//! explicitly so every view picks up the change on the next redraw.

use iced::advanced::text::IntoFragment;
use iced::widget::{PickList, Text, TextInput};

use crate::ui::theme::ui_font;

/// [`iced::widget::text`] in the active UI font.
pub fn text<'a>(content: impl IntoFragment<'a>) -> Text<'a> {
    iced::widget::text(content).font(ui_font())
}

/// [`iced::widget::text_input`] in the active UI font.
pub fn text_input<'a, Message: Clone>(
    placeholder: &str,
    value: &str,
) -> TextInput<'a, Message> {
    iced::widget::text_input(placeholder, value).font(ui_font())
}

/// [`iced::widget::pick_list`] in the active UI font.
pub fn pick_list<'a, T, L, V, Message>(
    options: L,
    selected: Option<V>,
    on_selected: impl Fn(T) -> Message + 'a,
) -> PickList<'a, T, L, V, Message>
where
    T: ToString + PartialEq + Clone + 'a,
    L: std::borrow::Borrow<[T]> + 'a,
    V: std::borrow::Borrow<T> + 'a,
    Message: Clone,
{
    iced::widget::pick_list(options, selected, on_selected).font(ui_font())
}
