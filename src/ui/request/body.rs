use iced::{
    Background, Border, Color, Element, Length,
    widget::{Space, button, column, container, row, text::Wrapping},
};

use crate::{
    domain::request::{BodyType, FormField, FormFieldType},
    message::{Message, RequestMsg},
    state::tabs::RequestTabState,
    ui::{
        components::{
            kv_table::{Actions, Row, kv_table},
            scroll, tooltip,
        },
        icons,
        theme::{mono, Palette, SPACE_MD, TEXT_SM, Tokens},
    },
};
use crate::ui::widgets::font::text;

const FORM_ACTIONS: Actions<Message> = Actions {
    toggle: |id| Message::Request(RequestMsg::FormFieldToggled(id)),
    key: |id, s| Message::Request(RequestMsg::FormFieldKeyChanged(id, s)),
    value: |id, s| Message::Request(RequestMsg::FormFieldValueChanged(id, s)),
    remove: |id| Message::Request(RequestMsg::FormFieldRemoved(id)),
    append: |field, s| Message::Request(RequestMsg::FormFieldAppended(field, s)),
    paste: Message::pasted,
};

const MULTIPART_HELP: &str = "Multipart form fields. Add a row for each text value or file to upload.";
const URLENCODED_HELP: &str = "Form fields are sent as application/x-www-form-urlencoded.";

pub fn view<'a>(tab: &'a RequestTabState, t: &'a Tokens) -> Element<'a, Message> {
    match tab.body_type {
        BodyType::None => container(
            column![
                text("No body").size(13).color(Palette::text_muted()),
                text("Pick a body type at the end of the tab bar")
                    .size(11)
                    .color(Palette::text_subtle()),
            ]
            .spacing(4)
            .align_x(iced::Alignment::Center),
        )
        .center_x(Length::Fill)
        .padding([24, 8])
        .into(),

        BodyType::Json => {
            let editor: Element<Message> = tab
                .body_editor
                .view()
                .map(|m| Message::Request(RequestMsg::BodyEdited(m)));
            match &tab.body_json_error {
                Some(error) => column![
                    container(editor).height(Length::Fill).width(Length::Fill),
                    json_error_bar(error),
                ]
                .height(Length::Fill)
                .width(Length::Fill)
                .into(),
                None => editor,
            }
        }

        BodyType::Xml | BodyType::Text => tab
            .body_editor
            .view()
            .map(|m| Message::Request(RequestMsg::BodyEdited(m))),

        BodyType::FormData => form_data_view(tab, t, true),

        BodyType::FormUrlEncoded => form_data_view(tab, t, false),

        BodyType::GraphQL => crate::ui::request::graphql::view(tab),
    }
}

/// The live JSON parse error under the body editor, with the location
/// serde_json reports.
fn json_error_bar<'a>(error: &'a str) -> Element<'a, Message> {
    let t = Palette::tokens();
    container(
        row![
            icons::alert_triangle().size(12).color(t.status.error),
            text("Invalid JSON")
                .size(11)
                .font(crate::ui::theme::ui_font_medium())
                .color(t.status.error),
            text(error).size(11).color(Palette::text_muted()),
        ]
        .spacing(6)
        .align_y(iced::Alignment::Center),
    )
    .style(move |_| iced::widget::container::Style {
        background: Some(Background::Color(t.error_soft)),
        ..Default::default()
    })
    .padding([5, 10])
    .width(Length::Fill)
    .into()
}

/// Expand + copy buttons for a form row, shown only when the value is in
/// preview mode (too big/multiline for an inline input). Small values stay
/// directly editable/selectable, so they need neither.
fn preview_actions<'a>(
    tab: &'a RequestTabState,
    field: &'a FormField,
    multipart: bool,
) -> Option<Element<'a, Message>> {
    let is_preview = (!multipart || field.field_type == FormFieldType::Text)
        && !crate::ui::request::cell::is_inline(&field.value);
    if !is_preview {
        return None;
    }
    let expanded = tab.form_viewers.contains_key(&field.id);
    Some(
        row![
            button(
                (if expanded {
                    icons::chevron_down()
                } else {
                    icons::chevron_right()
                })
                .size(10)
                .color(Palette::text_muted())
            )
            .on_press(Message::Request(RequestMsg::FormValueExpandToggled(field.id.clone())))
            .style(iced::widget::button::text)
            .padding([3, 4]),
            button(icons::copy().size(10).color(Palette::text_muted()))
                .on_press(Message::Request(RequestMsg::FormValueCopy(field.id.clone())))
                .style(iced::widget::button::text)
                .padding([3, 4]),
        ]
        .spacing(0)
        .align_y(iced::Alignment::Center)
        .into(),
    )
}

/// Height of an expanded form value, in pixels. The page editor scrolls
/// internally, so the row never grows with the value.
const FORM_VIEWER_HEIGHT: f32 = 240.0;

/// Paged full-value editor under an expanded preview row. Pages reuse the
/// response viewer's windowing (`page_starts`), and the page itself renders in
/// the shared code-editor UI — selectable, searchable, scrollable and
/// editable — so working with everything costs one bounded page regardless of
/// value size. Edits write back into the field value at once.
fn form_value_viewer<'a>(
    tab: &'a RequestTabState,
    field: &'a FormField,
) -> Option<Element<'a, Message>> {
    let viewer = tab.form_viewers.get(&field.id)?;
    let count = viewer.page_count();
    let page = viewer.page().min(count - 1);
    let (start, end) = viewer.page_span(&field.value);
    let id = field.id.as_str();
    let editor: Element<'a, Message> = viewer.editor().view().map(move |editor_message| {
        Message::Request(RequestMsg::FormValueEdited(id.to_owned(), editor_message))
    });

    let prev = button(icons::arrow_left().size(11).color(Palette::text_muted()))
        .padding([4, 6])
        .style(iced::widget::button::text);
    let prev = if page > 0 {
        prev.on_press(Message::Request(RequestMsg::FormValuePagePrev(id.to_owned())))
    } else {
        prev
    };
    let next = button(icons::arrow_right().size(11).color(Palette::text_muted()))
        .padding([4, 6])
        .style(iced::widget::button::text);
    let next = if page + 1 < count {
        next.on_press(Message::Request(RequestMsg::FormValuePageNext(id.to_owned())))
    } else {
        next
    };
    Some(
        container(
            column![
                row![
                    prev,
                    text(format!("Page {}/{}", page + 1, count))
                        .size(10)
                        .color(Palette::text_muted()),
                    next,
                    Space::new().width(Length::Fill),
                    text(format!(
                        "{} of {}",
                        rustman_core::text::human_size(end - start),
                        rustman_core::text::human_size(field.value.len())
                    ))
                    .size(10)
                    .color(Palette::text_subtle()),
                ]
                .spacing(4)
                .align_y(iced::Alignment::Center),
                container(editor)
                    .height(Length::Fixed(FORM_VIEWER_HEIGHT))
                    .width(Length::Fill),
            ]
            .spacing(4),
        )
        .style(|_| iced::widget::container::Style {
            background: Some(Background::Color(Palette::surface_high())),
            border: Border {
                color: Palette::border_subtle(),
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        })
        .padding([6, 8])
        .width(Length::Fill)
        .into(),
    )
}

fn form_type_toggle<'a>(id: &'a str, is_file: bool) -> Element<'a, Message> {
    let accent = Palette::accent();
    let muted = Palette::text_muted();
    button(text(if is_file { "File" } else { "Text" }).size(10).color(if is_file { accent } else { muted }))
        .on_press(Message::Request(RequestMsg::FormFieldTypeToggled(id.to_owned())))
        .style(move |_, _| iced::widget::button::Style {
            background: if is_file {
                Some(Background::Color(Palette::accent_soft()))
            } else {
                None
            },
            text_color: if is_file { accent } else { muted },
            border: iced::Border {
                color: if is_file { accent } else { Color::TRANSPARENT },
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        })
        .padding([2, 6])
        .into()
}

fn file_picker<'a>(id: &'a str, field: &'a FormField, t: &'a Tokens) -> Element<'a, Message> {
    let label = field.file_name.as_deref().unwrap_or("Choose file…");
    let color = if field.file_name.is_some() {
        Palette::text()
    } else {
        Palette::text_subtle()
    };
    // Clip the label inside its own cell so a long file name can never paint
    // over the Text/File toggle that follows the value column.
    let clipped = container(
        text(label)
            .size(TEXT_SM)
            .font(mono())
            .color(color)
            .wrapping(Wrapping::None),
    )
    .width(Length::Fill)
    .clip(true);
    let trigger = button(clipped)
        .on_press(Message::Request(RequestMsg::FormFieldPickFile(id.to_owned())))
        .style(move |_, _| iced::widget::button::Style {
            background: None,
            text_color: color,
            border: Border::default(),
            ..Default::default()
        })
        .padding([0.0, SPACE_MD])
        .width(Length::Fill);
    match &field.file_name {
        Some(name) => tooltip::tooltip(t, trigger, name.clone(), None),
        None => trigger.into(),
    }
}

fn form_data_view<'a>(tab: &'a RequestTabState, t: &'a Tokens, multipart: bool) -> Element<'a, Message> {
    let rows = tab
        .form_fields
        .iter()
        .map(|field| {
            let id = field.id.as_str();
            let is_file = multipart && field.field_type == FormFieldType::File;
            let toggle = multipart.then(|| form_type_toggle(id, is_file));
            let actions = preview_actions(tab, field, multipart);
            let suffix = match (toggle, actions) {
                (Some(toggle), Some(actions)) => Some(
                    row![toggle, actions]
                        .spacing(2)
                        .align_y(iced::Alignment::Center)
                        .into(),
                ),
                (Some(toggle), None) => Some(toggle),
                (None, Some(actions)) => Some(actions),
                (None, None) => None,
            };
            Row {
                id,
                enabled: field.enabled,
                key: field.key.as_str(),
                value: field.value.as_str(),
                suffix,
                value_override: is_file.then(|| file_picker(id, field, t)),
                detail: form_value_viewer(tab, field),
                key_completion: None,
                value_completion: None,
            }
        })
        .collect();
    let help = if multipart { MULTIPART_HELP } else { URLENCODED_HELP };
    scroll::vertical(t, kv_table(t, rows, FORM_ACTIONS, "Add field", Some(help))).into()
}
