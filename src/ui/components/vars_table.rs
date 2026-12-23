//! The editable variable table shared by the Environments sidebar, the
//! request Vars tab and the collection/folder/global variables dialog.

use std::collections::HashSet;
use std::rc::Rc;

use iced::widget::{Space, checkbox, column, container, row};
use iced::{Alignment, Background, Border, Element, Length, Padding};

use crate::domain::environment::{EnvVariable, VariableKind};
use crate::message::{AppMsg, Message};
use crate::ui::components::button::{self, Size, Variant};
use crate::ui::components::icon_button::{IconSize, icon_button};
use crate::ui::components::menu::{self, Align};
use crate::ui::components::{field, tooltip};
use crate::ui::icons::{self, eye, eye_closed};
use crate::ui::theme::{
    CONTROL_SM, HAIRLINE, mono, RADIUS_XS, SPACE_MD, SPACE_XS, TABLE_ROW_HEIGHT,
    TEXT_CAPTION, TEXT_SM, Tokens, ui_font_medium,
};
use crate::ui::widgets::font::{pick_list, text, text_input};

const KINDS: [VariableKind; 4] = [
    VariableKind::String,
    VariableKind::Number,
    VariableKind::Boolean,
    VariableKind::Object,
];

const CHECKBOX: f32 = 13.0;
/// Width of the leading enabled checkbox cell, shared by header and rows.
const CHECK_COLUMN: f32 = 16.0;
/// Width of the wide layout's secret column.
const SECRET_COLUMN: f32 = 28.0;

/// What each control of a variables table publishes. Shared so every row can
/// own a cheap clone inside its widget closures.
#[derive(Clone)]
pub struct VarActions {
    pub add: Message,
    pub remove: Rc<dyn Fn(String) -> Message>,
    pub toggle: Rc<dyn Fn(String) -> Message>,
    pub key: Rc<dyn Fn(String, String) -> Message>,
    pub value: Rc<dyn Fn(String, String) -> Message>,
    pub kind: Rc<dyn Fn(String, VariableKind) -> Message>,
    pub secret: Rc<dyn Fn(String) -> Message>,
    pub description: Rc<dyn Fn(String, String) -> Message>,
}

/// A variable-completion panel anchored to one row's key or value input.
pub struct VarCompletion<'a> {
    pub row_id: &'a str,
    /// `false` anchors under the name input, `true` under the value input.
    pub value: bool,
    pub panel: Element<'a, Message>,
    pub dismiss: Message,
}

/// All variable rows plus the "Add variable" button. `compact` stacks the
/// type/secret/description fields under the value so the table fits in the
/// narrow sidebar; otherwise the columns line up under one header.
pub fn variables_table<'a>(
    t: &'a Tokens,
    rows: &'a [EnvVariable],
    actions: &VarActions,
    revealed: &'a HashSet<String>,
    compact: bool,
    mut completion: Option<VarCompletion<'a>>,
    add_label: &'a str,
) -> Element<'a, Message> {
    let mut table = column![].width(Length::Fill);
    if compact {
        table = table.push(compact_header(t));
    } else {
        table = table.push(wide_header(t));
    }
    for (index, variable) in rows.iter().enumerate() {
        let duplicate = crate::state::sidebar::shadowed(rows, index);
        let row_completion = match completion.take() {
            Some(c) if c.row_id == variable.id => Some(c),
            other => {
                completion = other;
                None
            }
        };
        let row_el = if compact {
            compact_row(t, variable, actions, revealed, duplicate, row_completion)
        } else {
            wide_row(t, variable, actions, revealed, duplicate, row_completion)
        };
        table = table.push(row_el);
    }
    let add = button::button_with_icon(t, icons::plus(), add_label, Variant::Ghost, Size::Compact)
        .on_press(actions.add.clone());
    table
        .push(
            container(add)
                .height(TABLE_ROW_HEIGHT)
                .align_y(Alignment::Center)
                .padding(Padding {
                    left: SPACE_XS,
                    ..Padding::ZERO
                }),
        )
        .into()
}

fn wide_header<'a>(t: &'a Tokens) -> Element<'a, Message> {
    let caption = |label: &'static str| {
        text(label).size(TEXT_CAPTION).font(ui_font_medium()).color(t.text_muted)
    };
    container(
        row![
            Space::new().width(CHECK_COLUMN),
            caption("Variable").width(Length::FillPortion(3)),
            caption("Value").width(Length::FillPortion(4)),
            caption("Type").width(88.0),
            caption("Secret").width(SECRET_COLUMN),
            caption("Description").width(Length::FillPortion(3)),
            Space::new().width(24.0),
        ]
        .spacing(SPACE_MD)
        .align_y(Alignment::Center),
    )
    .height(CONTROL_SM)
    .align_y(Alignment::End)
    .padding(Padding {
        left: SPACE_XS,
        right: SPACE_XS,
        bottom: SPACE_XS,
        ..Padding::ZERO
    })
    .into()
}

fn compact_header<'a>(t: &'a Tokens) -> Element<'a, Message> {
    container(
        row![
            Space::new().width(CHECK_COLUMN),
            text("Variable").size(TEXT_CAPTION).font(ui_font_medium()).color(t.text_muted).width(Length::FillPortion(2)),
            text("Value").size(TEXT_CAPTION).font(ui_font_medium()).color(t.text_muted).width(Length::FillPortion(3)),
        ]
        .spacing(SPACE_XS),
    )
    .height(CONTROL_SM)
    .align_y(Alignment::End)
    .padding(Padding {
        bottom: SPACE_XS,
        ..Padding::ZERO
    })
    .into()
}

fn wide_row<'a>(
    t: &'a Tokens,
    variable: &'a EnvVariable,
    actions: &VarActions,
    revealed: &'a HashSet<String>,
    duplicate: bool,
    completion: Option<VarCompletion<'a>>,
) -> Element<'a, Message> {
    let id = variable.id.as_str();
    let check = enabled_box(t, variable, actions);
    let (key_completion, value_completion) = match completion {
        Some(c) if c.value => (None, Some(c)),
        other => (other, None),
    };
    let key: Element<'a, Message> = key_input(t, variable, actions, duplicate)
        .width(Length::FillPortion(3))
        .into();
    let key = wrap_completion(key, key_completion);
    let value = value_cell(t, variable, actions, revealed, Length::FillPortion(4));
    let value = wrap_completion(value, value_completion);
    let kind = kind_picker(variable, actions).width(Length::Fixed(88.0));
    let secret = secret_box(t, variable, actions);
    let set_description = actions.description.clone();
    let description = text_input("Description", &variable.description)
        .size(TEXT_CAPTION)
        .padding([0.0, SPACE_XS])
        .style(move |_, status| field::cell(t, status))
        .on_input(move |v| set_description(id.to_owned(), v))
        .width(Length::FillPortion(3));
    let remove = remove_button(t, variable, actions);
    framed(
        t,
        row![check, key, value, kind, secret, description, remove]
            .spacing(SPACE_MD)
            .align_y(Alignment::Center),
    )
}

fn compact_row<'a>(
    t: &'a Tokens,
    variable: &'a EnvVariable,
    actions: &VarActions,
    revealed: &'a HashSet<String>,
    duplicate: bool,
    completion: Option<VarCompletion<'a>>,
) -> Element<'a, Message> {
    let id = variable.id.as_str();
    let check = enabled_box(t, variable, actions);
    let (key_completion, value_completion) = match completion {
        Some(c) if c.value => (None, Some(c)),
        other => (other, None),
    };
    let key: Element<'a, Message> = key_input(t, variable, actions, duplicate)
        .width(Length::FillPortion(2))
        .into();
    let key = wrap_completion(key, key_completion);
    let value = value_cell(t, variable, actions, revealed, Length::FillPortion(3));
    let value = wrap_completion(value, value_completion);
    let remove = remove_button(t, variable, actions);
    let kind = kind_picker(variable, actions).width(Length::Fixed(78.0));
    let toggle_secret = actions.secret.clone();
    let secret = row![
        checkbox(variable.secret)
            .on_toggle(move |_| toggle_secret(id.to_owned()))
            .size(CHECKBOX)
            .spacing(0)
            .style(move |_, status| checkbox_style(t, status)),
        text("Secret").size(TEXT_CAPTION).color(t.text_muted),
    ]
    .spacing(SPACE_XS)
    .align_y(Alignment::Center);
    let set_description = actions.description.clone();
    let description = text_input("Description", &variable.description)
        .size(TEXT_CAPTION)
        .padding([0.0, SPACE_XS])
        .style(move |_, status| field::cell(t, status))
        .on_input(move |v| set_description(id.to_owned(), v))
        .width(Length::Fill);
    let top = row![check, key, value, remove]
        .spacing(SPACE_XS)
        .align_y(Alignment::Center);
    let bottom = row![Space::new().width(CHECK_COLUMN + SPACE_XS), kind, secret, description]
        .spacing(SPACE_XS)
        .align_y(Alignment::Center)
        .padding(Padding {
            bottom: SPACE_XS,
            ..Padding::ZERO
        });
    column![
        container(top).height(TABLE_ROW_HEIGHT - HAIRLINE).align_y(Alignment::Center),
        bottom,
        hairline(t),
    ]
    .into()
}

fn wrap_completion<'a>(
    anchor: Element<'a, Message>,
    completion: Option<VarCompletion<'a>>,
) -> Element<'a, Message> {
    let (panel, dismiss) = match completion {
        Some(c) => (Some(c.panel), Some(c.dismiss)),
        None => (None, None),
    };
    menu::popover_opt(anchor, panel, Align::Start, dismiss)
}

fn enabled_box<'a>(t: &'a Tokens, variable: &'a EnvVariable, actions: &VarActions) -> Element<'a, Message> {
    let id = variable.id.as_str();
    let toggle = actions.toggle.clone();
    container(
        checkbox(variable.enabled)
            .on_toggle(move |_| toggle(id.to_owned()))
            .size(CHECKBOX)
            .spacing(0)
            .style(move |_, status| checkbox_style(t, status)),
    )
    .width(Length::Fixed(CHECK_COLUMN))
    .center_y(Length::Fixed(TABLE_ROW_HEIGHT - HAIRLINE))
    .into()
}

fn key_input<'a>(
    t: &'a Tokens,
    variable: &'a EnvVariable,
    actions: &VarActions,
    duplicate: bool,
) -> iced::widget::TextInput<'a, Message> {
    let id = variable.id.as_str();
    let key = actions.key.clone();
    text_input("name", &variable.key)
        .size(TEXT_SM)
        .font(mono())
        .padding([0.0, SPACE_XS])
        .style(move |_, status| iced::widget::text_input::Style {
            value: if duplicate { t.status.error } else { t.text },
            ..field::cell(t, status)
        })
        .on_input(move |v| key(id.to_owned(), v))
}

fn value_cell<'a>(
    t: &'a Tokens,
    variable: &'a EnvVariable,
    actions: &VarActions,
    revealed: &'a HashSet<String>,
    width: Length,
) -> Element<'a, Message> {
    let id = variable.id.as_str();
    let hidden = variable.secret && !revealed.contains(id);
    let set_value = actions.value.clone();
    let input: Element<'a, Message> = if crate::ui::request::cell::is_inline(&variable.value) {
        text_input("value", &variable.value)
            .size(TEXT_SM)
            .font(mono())
            .secure(hidden)
            .padding([0.0, SPACE_XS])
            .style(move |_, status| field::cell(t, status))
            .on_input(move |v| set_value(id.to_owned(), v))
            .into()
    } else if hidden {
        text("••••••").size(TEXT_SM).font(mono()).color(t.text_muted).into()
    } else {
        crate::ui::request::cell::preview(&variable.value, t)
    };
    if variable.secret {
        let (icon, label) = if hidden { (eye(), "Show secret") } else { (eye_closed(), "Hide secret") };
        let toggle = icon_button(t, icon, IconSize::Small)
            .on_press(Message::App(AppMsg::VariableRevealToggled(id.to_owned())));
        let toggle = tooltip(t, toggle, label, None);
        row![input, toggle]
            .spacing(SPACE_XS)
            .align_y(Alignment::Center)
            .width(width)
            .into()
    } else {
        container(input).width(width).into()
    }
}

fn kind_picker<'a>(
    variable: &'a EnvVariable,
    actions: &VarActions,
) -> iced::widget::PickList<'a, VariableKind, Vec<VariableKind>, VariableKind, Message> {
    let id = variable.id.clone();
    let kind_fn = actions.kind.clone();
    pick_list(KINDS.to_vec(), Some(variable.kind), move |kind| kind_fn(id.clone(), kind))
        .text_size(TEXT_CAPTION)
        .padding([2.0, SPACE_XS])
        .style(crate::ui::styles::pick_list)
}

fn secret_box<'a>(t: &'a Tokens, variable: &'a EnvVariable, actions: &VarActions) -> Element<'a, Message> {
    let id = variable.id.as_str();
    let toggle = actions.secret.clone();
    container(
        checkbox(variable.secret)
            .on_toggle(move |_| toggle(id.to_owned()))
            .size(CHECKBOX)
            .spacing(0)
            .style(move |_, status| checkbox_style(t, status)),
    )
    .width(Length::Fixed(SECRET_COLUMN))
    .center_y(Length::Fixed(TABLE_ROW_HEIGHT - HAIRLINE))
    .into()
}

fn remove_button<'a>(t: &'a Tokens, variable: &'a EnvVariable, actions: &VarActions) -> Element<'a, Message> {
    let id = variable.id.as_str();
    icon_button(t, icons::close().size(TEXT_CAPTION), IconSize::Small).on_press((actions.remove)(id.to_owned())).into()
}

fn framed<'a>(t: &'a Tokens, content: iced::widget::Row<'a, Message>) -> Element<'a, Message> {
    column![
        container(content)
            .height(TABLE_ROW_HEIGHT - HAIRLINE)
            .align_y(Alignment::Center)
            .padding(Padding {
                left: SPACE_XS,
                right: SPACE_XS,
                ..Padding::ZERO
            }),
        hairline(t),
    ]
    .into()
}

fn hairline<'a>(t: &'a Tokens) -> Element<'a, Message> {
    container(Space::new().width(Length::Fill).height(HAIRLINE))
        .style(move |_| container::Style {
            background: Some(Background::Color(t.border)),
            ..Default::default()
        })
        .into()
}

fn checkbox_style(t: &Tokens, status: iced::widget::checkbox::Status) -> iced::widget::checkbox::Style {
    use iced::widget::checkbox::Status;
    let checked = matches!(
        status,
        Status::Active { is_checked: true } | Status::Hovered { is_checked: true } | Status::Disabled { is_checked: true }
    );
    iced::widget::checkbox::Style {
        background: Background::Color(if checked { t.accent_fill } else { t.surface }),
        icon_color: t.on_accent,
        border: Border {
            color: if checked { t.accent_fill } else { t.border_strong },
            width: if checked { 0.0 } else { HAIRLINE },
            radius: RADIUS_XS.into(),
        },
        text_color: None,
    }
}
