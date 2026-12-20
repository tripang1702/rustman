//! The variable-completion popup under the request tabs: variables from every
//! scope, with the effective value (secrets masked) and where each comes from.

use iced::widget::{button, column, container, row, text};
use iced::{Alignment, Background, Border, Element, Length, Padding};

use crate::message::{Message, RequestMsg};
use crate::state::tabs::RequestTabState;
use crate::ui::components::menu::panel_style;
use crate::ui::icons;
use crate::ui::theme::{
    CONTROL_LG, RADIUS_SM, SPACE_LG, SPACE_MD, SPACE_XS, TEXT_CAPTION, TEXT_SM, Tokens,
};
use rustman_core::vars::{VariableEntry, VariableScope, VariableScopeKind};

const MAX_ROWS: usize = 10;
const VALUE_CHARS: usize = 42;

/// The matching variables for the open completion, owned so the caller can
/// drop the scope before returning the view.
pub fn matching(tab: &RequestTabState, scope: &VariableScope) -> Vec<VariableEntry> {
    let Some(completion) = &tab.completion else {
        return Vec::new();
    };
    let query = completion.query.to_lowercase();
    scope
        .entries()
        .into_iter()
        .filter(|e| query.is_empty() || e.name.to_lowercase().starts_with(&query))
        .take(MAX_ROWS)
        .collect()
}

pub fn view<'a>(entries: Vec<VariableEntry>, t: &'a Tokens) -> Element<'a, Message> {
    let mut list = column![];
    if entries.is_empty() {
        list = list.push(
            container(text("No matching variables").size(TEXT_SM).color(t.on_raised.text_muted))
                .padding([SPACE_XS, SPACE_MD]),
        );
    } else {
        for entry in entries {
            list = list.push(entry_row(t, entry));
        }
    }
    let panel = container(list)
        .width(Length::Fill)
        .style(move |_| panel_style(t));
    container(
        container(panel)
            .max_width(460.0)
            .padding(Padding {
                left: SPACE_LG,
                right: SPACE_LG,
                bottom: SPACE_XS,
                ..Padding::ZERO
            }),
    )
    .width(Length::Fill)
    .into()
}

fn entry_row<'a>(t: &'a Tokens, entry: VariableEntry) -> Element<'a, Message> {
    let value = if entry.secret {
        "••••••".to_owned()
    } else if entry.value.chars().count() > VALUE_CHARS {
        format!("{}…", entry.value.chars().take(VALUE_CHARS).collect::<String>())
    } else {
        entry.value.clone()
    };
    let scope_icon = match entry.scope {
        VariableScopeKind::Request => icons::braces(),
        VariableScopeKind::Folder => icons::folder(),
        VariableScopeKind::Environment => icons::environments(),
        VariableScopeKind::Collection => icons::collections(),
        VariableScopeKind::Global => icons::globe(),
        VariableScopeKind::Runtime => icons::play(),
    };
    let name = entry.name.clone();
    let content = row![
        container(scope_icon.size(TEXT_SM).color(t.on_raised.text_muted)),
        text(entry.name).size(TEXT_SM).color(t.text),
        text(value).size(TEXT_CAPTION).color(t.on_raised.text_muted).width(Length::Fill),
        text(entry.scope.label()).size(TEXT_CAPTION).color(t.text_subtle),
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center);
    button(content)
        .on_press(Message::Request(RequestMsg::CompletionAccepted(name)))
        .width(Length::Fill)
        .height(CONTROL_LG)
        .padding(Padding::from([0.0, SPACE_MD]))
        .style(move |_, status| {
            use iced::widget::button::Status;
            iced::widget::button::Style {
                background: matches!(status, Status::Hovered | Status::Pressed)
                    .then_some(Background::Color(t.on_raised.hover)),
                text_color: t.text,
                border: Border {
                    radius: RADIUS_SM.into(),
                    ..Default::default()
                },
                ..Default::default()
            }
        })
        .into()
}
