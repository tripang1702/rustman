//! Response example dialogs: naming the current response, and creating an
//! example by hand without sending.

use iced::widget::{Space, column, container, row, text_editor};
use iced::{Background, Border, Element, Length};

use crate::app::AppState;
use crate::message::{ExampleMsg, Message};
use crate::state::examples::{create_name_input_id, save_name_input_id};
use crate::ui::components::{Surface, field};
use crate::ui::theme::{HAIRLINE, mono, RADIUS_SM, SPACE_MD, TEXT_SM, Tokens};

use super::locations::name_field;
use super::{Dialog, MEDIUM, NARROW, cancel, confirm, label, note, paragraph, title};

const HEADERS_HEIGHT: f32 = 96.0;
const BODY_HEIGHT: f32 = 150.0;
const STATUS_WIDTH: f32 = 120.0;

pub(in crate::ui::layout) fn save_example_dialog(state: &AppState) -> Element<'_, Message> {
    let t = state.tokens();
    let Some(dialog) = &state.save_example_dialog else {
        return Space::new().into();
    };
    let send = Message::Example;
    let name = name_field(t, "Example name", &dialog.name)
        .id(save_name_input_id())
        .on_input(move |s| send(ExampleMsg::SaveNameChanged(s)))
        .on_submit(send(ExampleMsg::SaveConfirmed));
    let can_save = !dialog.name.trim().is_empty();
    let body = column![label(t, "Name"), name].spacing(0.0);
    Dialog {
        width: NARROW,
        title: title(t, "Save response example"),
        subtitle: Some(paragraph(
            t,
            "The request as saved now and this response are kept with the request and included in its documentation.",
        )),
        body: body.into(),
        footer: vec![
            cancel(t, "Cancel", send(ExampleMsg::SaveClosed)),
            confirm(t, "Save", can_save.then(|| send(ExampleMsg::SaveConfirmed))),
        ],
        dismiss: send(ExampleMsg::SaveClosed),
    }
    .view(t)
}

pub(in crate::ui::layout) fn create_example_dialog(state: &AppState) -> Element<'_, Message> {
    let t = state.tokens();
    let Some(dialog) = &state.create_example_dialog else {
        return Space::new().into();
    };
    let send = Message::Example;
    let name = name_field(t, "Example name", &dialog.name)
        .id(create_name_input_id())
        .on_input(move |s| send(ExampleMsg::CreateNameChanged(s)))
        .on_submit(send(ExampleMsg::CreateConfirmed));
    let status = name_field(t, "200", &dialog.status)
        .width(STATUS_WIDTH)
        .on_input(move |s| send(ExampleMsg::CreateStatusChanged(s)));
    let status_text = name_field(t, "OK", &dialog.status_text)
        .on_input(move |s| send(ExampleMsg::CreateStatusTextChanged(s)));
    let headers = editor(
        t,
        &dialog.headers,
        HEADERS_HEIGHT,
        |action| Message::Example(ExampleMsg::CreateHeadersEdited(action)),
    );
    let body = editor(t, &dialog.body, BODY_HEIGHT, |action| {
        Message::Example(ExampleMsg::CreateBodyEdited(action))
    });
    let status_valid = dialog.parsed_status().is_some();
    let can_confirm = dialog.can_confirm();
    let mut content = column![
        label(t, "Name"),
        name,
        Space::new().height(SPACE_MD),
        row![
            column![label(t, "Status"), status].width(STATUS_WIDTH),
            column![label(t, "Status text"), status_text].width(Length::Fill),
        ]
        .spacing(SPACE_MD),
    ]
    .spacing(0.0);
    if !status_valid {
        content = content.push(note("Status must be a whole number from 0 to 65535", t.status.error));
    }
    content = content
        .push(Space::new().height(SPACE_MD))
        .push(label(t, "Headers"))
        .push(note("One per line as Name: value", t.on_raised.text_muted))
        .push(headers)
        .push(Space::new().height(SPACE_MD))
        .push(label(t, "Body"))
        .push(body);
    Dialog {
        width: MEDIUM,
        title: title(t, "Create response example"),
        subtitle: Some(paragraph(
            t,
            "Saved with this request and included in its documentation, without sending anything.",
        )),
        body: content.into(),
        footer: vec![
            cancel(t, "Cancel", send(ExampleMsg::CreateClosed)),
            confirm(t, "Create", can_confirm.then(|| send(ExampleMsg::CreateConfirmed))),
        ],
        dismiss: send(ExampleMsg::CreateClosed),
    }
    .view(t)
}

fn editor<'a>(
    t: &'a Tokens,
    content: &'a text_editor::Content,
    height: f32,
    on_action: impl Fn(text_editor::Action) -> Message + 'a,
) -> Element<'a, Message> {
    let widget = text_editor(content)
        .on_action(on_action)
        .font(mono())
        .size(TEXT_SM)
        .height(Length::Fill)
        .padding(SPACE_MD)
        .style(move |_, status| text_editor::Style {
            background: Background::Color(t.surface),
            border: Border {
                color: field::field_border(
                    t,
                    Surface::Raised,
                    !matches!(status, text_editor::Status::Active | text_editor::Status::Disabled),
                ),
                width: HAIRLINE,
                radius: RADIUS_SM.into(),
            },
            placeholder: t.text_subtle,
            value: t.text,
            selection: field::selection(t),
        });
    container(widget).height(height).into()
}
