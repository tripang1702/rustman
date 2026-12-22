//! The variable-completion popup: variables from every scope, with the
//! effective value (secrets masked) and where each comes from. It floats
//! under the active field (`menu::popover`) and supports keyboard selection.

use iced::widget::{button, column, container, row, text};
use iced::{Alignment, Background, Border, Element, Length, Padding};

use crate::message::{Message, RequestMsg};
use crate::state::tabs::{CompletionField, RequestTabState};
use crate::ui::components::menu::{self, Align, panel_style};
use crate::ui::icons;
use crate::ui::theme::{
    CONTROL_LG, RADIUS_SM, SPACE_MD, SPACE_XS, TEXT_CAPTION, TEXT_SM, Tokens,
};
use rustman_core::vars::{VariableEntry, VariableScope, VariableScopeKind};

const MAX_ROWS: usize = 10;
const VALUE_CHARS: usize = 42;
/// Width of the floating suggestion panel.
const PANEL_WIDTH: f32 = 440.0;

/// The matching variables for the open completion, best match first: an
/// exact name, then prefix matches, then names containing the query.
pub fn matching(tab: &RequestTabState, scope: &VariableScope) -> Vec<VariableEntry> {
    let Some(completion) = &tab.completion else {
        return Vec::new();
    };
    let query = completion.query.to_lowercase();
    let mut entries: Vec<VariableEntry> = scope.entries();
    if !query.is_empty() {
        entries.retain(|e| e.name.to_lowercase().contains(&query));
        entries.sort_by_key(|e| {
            let name = e.name.to_lowercase();
            if name == query {
                0
            } else if name.starts_with(&query) {
                1
            } else {
                2
            }
        });
    }
    entries.truncate(MAX_ROWS);
    entries
}

/// The anchored panel for `field` while completion is open on it.
pub fn panel_for<'a>(
    tab: &RequestTabState,
    scope: &VariableScope,
    field: &CompletionField,
    t: &'a Tokens,
) -> Option<Element<'a, Message>> {
    let completion = tab.completion.as_ref()?;
    if &completion.field != field {
        return None;
    }
    let entries = matching(tab, scope);
    let selected = completion.selected.min(entries.len().saturating_sub(1));
    Some(panel(entries, selected, t))
}

/// Floats `panel` under `anchor` when the popup is open for that field.
/// Outside presses and Escape dismiss the popup. The popover wrapper stays
/// in the tree even with no panel, so the anchor keeps its widget state
/// (focus and caret) when the popup opens or closes.
pub fn anchored<'a>(
    anchor: impl Into<Element<'a, Message>>,
    panel: Option<Element<'a, Message>>,
) -> Element<'a, Message> {
    menu::popover(
        anchor,
        panel,
        Align::Start,
        Message::Request(RequestMsg::CompletionDismissed),
    )
}

pub fn panel<'a>(entries: Vec<VariableEntry>, selected: usize, t: &'a Tokens) -> Element<'a, Message> {
    let mut list = column![].width(Length::Fill);
    if entries.is_empty() {
        list = list.push(
            container(text("No matching variables").size(TEXT_SM).color(t.on_raised.text_muted))
                .padding([SPACE_XS, SPACE_MD]),
        );
    } else {
        let selected = selected.min(entries.len() - 1);
        for (index, entry) in entries.into_iter().enumerate() {
            list = list.push(entry_row(t, entry, index == selected));
        }
        list = list.push(
            container(
                text("↑↓ move · Tab insert · Esc close")
                    .size(TEXT_CAPTION)
                    .color(t.on_raised.text_muted),
            )
            .padding(Padding {
                left: SPACE_MD,
                right: SPACE_MD,
                top: SPACE_XS,
                bottom: SPACE_XS,
            }),
        );
    }
    container(list)
        .width(PANEL_WIDTH)
        .padding(Padding {
            top: SPACE_XS,
            bottom: SPACE_XS,
            ..Padding::ZERO
        })
        .style(move |_| panel_style(t))
        .into()
}

fn entry_row<'a>(t: &'a Tokens, entry: VariableEntry, selected: bool) -> Element<'a, Message> {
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
        VariableScopeKind::DotEnv => icons::file_input(),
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
            let background = if selected {
                Background::Color(t.on_raised.selected)
            } else if matches!(status, Status::Hovered | Status::Pressed) {
                Background::Color(t.on_raised.hover)
            } else {
                Background::Color(iced::Color::TRANSPARENT)
            };
            iced::widget::button::Style {
                background: Some(background),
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
