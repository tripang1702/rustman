//! The variable-completion popup: variables from every scope, grouped under
//! one heading per scope with the effective value (secrets masked). It floats
//! under the active field (`menu::popover`) and supports keyboard selection.

use iced::widget::{Space, button, column, container, row};
use iced::{Alignment, Background, Border, Element, Length, Padding};

use crate::message::{Message, RequestMsg};
use crate::state::tabs::{CompletionField, RequestTabState};
use crate::ui::components::Surface;
use crate::ui::components::kbd::{KeyCap, kbd};
use crate::ui::components::menu::{self, Align, panel_style};
use crate::ui::components::scroll;
use crate::ui::icons;
use crate::ui::theme::{
    CONTROL_LG, HAIRLINE, mono, RADIUS_SM, SPACE_LG, SPACE_MD, SPACE_XS, TEXT_CAPTION, TEXT_SM,
    Tokens, ui_font_medium,
};
use crate::ui::tree_label::{Face, Measured};
use crate::ui::widgets::font::text;
use rustman_core::vars::{VariableEntry, VariableScope, VariableScopeKind};

const MAX_ROWS: usize = 10;
/// Values longer than this are cut before measuring; the fitted text still
/// ellipsizes to the value column.
const VALUE_CHARS: usize = 80;
/// Width of the floating suggestion panel.
const PANEL_WIDTH: f32 = 480.0;
/// Height of one suggestion row, a step below the standard menu row.
const ROW_HEIGHT: f32 = CONTROL_LG - 2.0;
/// Fixed name column so every value starts on the same line.
const NAME_COLUMN: f32 = 168.0;
/// Room for the value beside the name column.
const VALUE_COLUMN: f32 = PANEL_WIDTH - 2.0 * TEXT_INSET - NAME_COLUMN - SPACE_LG;
const GROUP_HEIGHT: f32 = 24.0;
const FOOTER_HEIGHT: f32 = 28.0;
const LIST_MAX_HEIGHT: f32 = 392.0;
/// A selected row is inset from the panel edge and padded from its own.
const ROW_INSET: f32 = SPACE_XS;
const ROW_PADDING: f32 = SPACE_LG;
/// Where row labels and group headings line up.
const TEXT_INSET: f32 = ROW_INSET + ROW_PADDING;

/// The matching variables for the open completion, grouped by scope (most
/// specific scope first), best match first inside each scope: an exact name,
/// then prefix matches, then names containing the query.
pub fn matching(tab: &RequestTabState, scope: &VariableScope) -> Vec<VariableEntry> {
    let Some(completion) = &tab.completion else {
        return Vec::new();
    };
    let query = completion.query.to_lowercase();
    let mut groups: Vec<(u8, u8, Vec<(u8, VariableEntry)>)> = Vec::new();
    for entry in scope.entries() {
        let name = entry.name.to_lowercase();
        if !query.is_empty() && !name.contains(&query) {
            continue;
        }
        let rank = match_rank(&name, &query);
        let order = scope_order(entry.scope);
        if let Some((_, _, bucket)) = groups.iter_mut().find(|(_, kind, _)| *kind == order) {
            bucket.push((rank, entry));
        } else {
            groups.push((rank, order, vec![(rank, entry)]));
        }
    }
    for (best, _, bucket) in &mut groups {
        bucket.sort_by(|(ra, a), (rb, b)| ra.cmp(rb).then_with(|| a.name.cmp(&b.name)));
        *best = bucket.iter().map(|(rank, _)| *rank).min().unwrap_or(u8::MAX);
    }
    groups.sort_by_key(|(best, kind, _)| (*best, *kind));
    groups
        .into_iter()
        .flat_map(|(_, _, bucket)| bucket.into_iter().map(|(_, entry)| entry))
        .take(MAX_ROWS)
        .collect()
}

fn match_rank(lower_name: &str, query: &str) -> u8 {
    if query.is_empty() || lower_name == query {
        0
    } else if lower_name.starts_with(query) {
        1
    } else {
        2
    }
}

/// Scope precedence, nearest to the request first.
fn scope_order(scope: VariableScopeKind) -> u8 {
    match scope {
        VariableScopeKind::Request => 0,
        VariableScopeKind::Folder => 1,
        VariableScopeKind::Environment => 2,
        VariableScopeKind::Collection => 3,
        VariableScopeKind::Global => 4,
        VariableScopeKind::DotEnv => 5,
        VariableScopeKind::Runtime => 6,
    }
}

fn scope_icon(scope: VariableScopeKind) -> iced::widget::Text<'static> {
    match scope {
        VariableScopeKind::Request => icons::braces(),
        VariableScopeKind::Folder => icons::folder(),
        VariableScopeKind::Environment => icons::environments(),
        VariableScopeKind::Collection => icons::collections(),
        VariableScopeKind::Global => icons::globe(),
        VariableScopeKind::DotEnv => icons::file_input(),
        VariableScopeKind::Runtime => icons::play(),
    }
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
    if entries.is_empty() {
        return container(
            row![
                icons::braces().size(TEXT_SM).color(t.on_raised.text_muted),
                text("No matching variables").size(TEXT_SM).color(t.on_raised.text_muted),
            ]
            .spacing(SPACE_MD)
            .align_y(Alignment::Center),
        )
        .width(PANEL_WIDTH)
        .padding(Padding {
            top: SPACE_LG,
            bottom: SPACE_LG,
            left: TEXT_INSET,
            right: TEXT_INSET,
        })
        .style(move |_| panel_style(t))
        .into();
    }
    let selected = selected.min(entries.len() - 1);
    let mut groups: Vec<(VariableScopeKind, Vec<VariableEntry>)> = Vec::new();
    for entry in entries {
        let scope = entry.scope;
        match groups.last_mut() {
            Some((last, group)) if *last == scope => group.push(entry),
            _ => groups.push((scope, vec![entry])),
        }
    }
    let mut list = column![].width(Length::Fill);
    let mut index = 0;
    for (scope, group) in groups {
        list = list.push(group_header(t, scope, group.len()));
        for entry in group {
            let row_selected = index == selected;
            index += 1;
            list = list.push(entry_row(t, entry, row_selected));
        }
    }
    let list = container(scroll::vertical(t, list).width(Length::Fill))
        .max_height(LIST_MAX_HEIGHT);
    container(column![list, rule(t), footer(t)])
        .width(PANEL_WIDTH)
        .padding(Padding {
            top: SPACE_XS,
            bottom: SPACE_XS,
            ..Padding::ZERO
        })
        .style(move |_| panel_style(t))
        .into()
}

fn group_header<'a>(t: &'a Tokens, scope: VariableScopeKind, count: usize) -> Element<'a, Message> {
    container(
        row![
            scope_icon(scope).size(TEXT_SM).color(t.on_raised.text_muted),
            text(scope.label())
                .size(TEXT_CAPTION)
                .font(ui_font_medium())
                .color(t.on_raised.text_muted),
            Space::new().width(Length::Fill),
            text(count.to_string()).size(TEXT_CAPTION).color(t.on_raised.text_muted),
        ]
        .spacing(SPACE_XS + 2.0)
        .align_y(Alignment::Center),
    )
    .height(GROUP_HEIGHT)
    .align_y(Alignment::Center)
    .padding(Padding {
        left: TEXT_INSET,
        right: TEXT_INSET,
        ..Padding::ZERO
    })
    .into()
}

fn entry_row<'a>(t: &'a Tokens, entry: VariableEntry, selected: bool) -> Element<'a, Message> {
    let raw_value = if entry.secret {
        "••••••".to_owned()
    } else {
        entry.value.chars().take(VALUE_CHARS).collect()
    };
    let fitted_name = Measured::new(entry.name.clone(), TEXT_SM, Face::Mono).fitted(NAME_COLUMN);
    let fitted_value = Measured::new(raw_value.clone(), TEXT_SM, Face::Mono).fitted(VALUE_COLUMN);
    let name_text = text(fitted_name.unwrap_or_else(|| entry.name.clone()))
        .size(TEXT_SM)
        .font(mono())
        .color(t.text)
        .wrapping(iced_core::text::Wrapping::None);
    let value_text = text(fitted_value.unwrap_or(raw_value))
        .size(TEXT_SM)
        .font(mono())
        .color(t.on_raised.text_muted)
        .wrapping(iced_core::text::Wrapping::None);
    let mut value_row = row![].spacing(SPACE_XS).align_y(Alignment::Center);
    if entry.secret {
        value_row = value_row.push(
            icons::lock()
                .size(TEXT_CAPTION)
                .color(t.on_raised.text_muted),
        );
    }
    value_row = value_row.push(value_text);
    let content = row![
        container(name_text).width(NAME_COLUMN),
        container(value_row).width(Length::Fill),
    ]
    .spacing(SPACE_LG)
    .align_y(Alignment::Center);
    let name = entry.name;
    let button = button(container(content).center_y(Length::Fill))
        .on_press(Message::Request(RequestMsg::CompletionAccepted(name)))
        .width(Length::Fill)
        .height(ROW_HEIGHT)
        .padding(Padding::from([0.0, ROW_PADDING]))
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
        });
    container(button)
        .padding([1.0, ROW_INSET])
        .into()
}

fn rule<'a>(t: &'a Tokens) -> Element<'a, Message> {
    container(Space::new().width(Length::Fill).height(HAIRLINE))
        .style(move |_| container::Style {
            background: Some(Background::Color(t.on_raised.border)),
            ..Default::default()
        })
        .into()
}

fn footer<'a>(t: &'a Tokens) -> Element<'a, Message> {
    container(
        row![
            hint(t, "↑↓", "Move"),
            hint(t, "Tab", "Insert"),
            hint(t, "Esc", "Close"),
        ]
        .spacing(SPACE_LG)
        .align_y(Alignment::Center),
    )
    .height(FOOTER_HEIGHT)
    .align_y(Alignment::Center)
    .padding(Padding {
        left: TEXT_INSET,
        right: TEXT_INSET,
        ..Padding::ZERO
    })
    .into()
}

fn hint<'a>(t: &'a Tokens, key: &'a str, label: &'a str) -> Element<'a, Message> {
    row![
        kbd(t, KeyCap::Text(key), Surface::Raised),
        text(label).size(TEXT_CAPTION).color(t.on_raised.text_muted),
    ]
    .spacing(SPACE_XS + 2.0)
    .align_y(Alignment::Center)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::environment::EnvVariable;
    use crate::state::tabs::{Completion, CompletionField, RequestTabState};
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::{Id, Operation};
    use iced::{Pixels, Rectangle};
    use iced_runtime::user_interface::{Cache, UserInterface};
    use rustman_core::vars::VariableLayer;

    fn entry(name: &str, value: &str, scope: VariableScopeKind) -> VariableEntry {
        VariableEntry {
            name: name.into(),
            value: value.into(),
            scope,
            secret: false,
        }
    }

    fn completion_tab(query: &str) -> RequestTabState {
        let mut tab = RequestTabState::new();
        tab.completion = Some(Completion {
            field: CompletionField::Url,
            query: query.into(),
            selected: 0,
            cursor: 2,
        });
        tab
    }

    #[test]
    fn matching_groups_by_scope_and_ranks_inside_each_scope() {
        let mut scope = VariableScope::empty();
        scope.push(VariableLayer::Global(
            [("other".to_owned(), "g".to_owned())].into_iter().collect(),
        ));
        scope.push(VariableLayer::Collection(vec![
            EnvVariable::new("beta".into(), "c".into()),
            EnvVariable::new("alpha".into(), "a".into()),
            EnvVariable::new("alerts".into(), "c2".into()),
        ]));
        scope.push(VariableLayer::Environment(vec![EnvVariable::new(
            "alerts".into(),
            "e".into(),
        )]));

        let tab = completion_tab("");
        let names: Vec<String> = matching(&tab, &scope)
            .into_iter()
            .map(|entry| entry.name)
            .collect();
        assert_eq!(names, ["alerts", "alpha", "beta", "other"]);

        let tab = completion_tab("al");
        let names: Vec<String> = matching(&tab, &scope)
            .into_iter()
            .map(|entry| entry.name)
            .collect();
        assert_eq!(names, ["alerts", "alpha"], "a prefix match leads a contains match");
    }

    #[derive(Default)]
    struct Texts(Vec<String>);

    impl Operation for Texts {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
            operate(self);
        }

        fn text(&mut self, _id: Option<&Id>, _bounds: Rectangle, text: &str) {
            self.0.push(text.to_owned());
        }
    }

    fn rendered_texts(element: Element<'_, Message>) -> Vec<String> {
        let mut renderer = iced::futures::executor::block_on(
            <iced::Renderer as Headless>::new(
                crate::ui::theme::ui_font(),
                Pixels(16.0),
                Some("tiny-skia"),
            ),
        )
        .expect("software renderer");
        let mut ui = UserInterface::build(
            element,
            iced::Size::new(600.0, 500.0),
            Cache::default(),
            &mut renderer,
        );
        let mut texts = Texts::default();
        ui.operate(&renderer, &mut texts);
        texts.0
    }

    #[test]
    fn the_panel_shows_one_scope_heading_and_a_keyboard_footer() {
        let t = Tokens::for_theme(1);
        let entries = vec![
            entry("apih58", "https://api58.psn.co.id", VariableScopeKind::Collection),
            entry("local", "http://localhost:6970", VariableScopeKind::Collection),
        ];
        let texts = rendered_texts(panel(entries, 0, t));
        assert_eq!(
            texts.iter().filter(|text| *text == "Collection").count(),
            1,
            "the scope heading is shown once, not on every row: {texts:?}"
        );
        for expected in ["2", "apih58", "https://api58.psn.co.id", "local", "Move", "Insert", "Close"] {
            assert!(texts.iter().any(|text| text == expected), "missing {expected:?}: {texts:?}");
        }

        let empty = rendered_texts(panel(Vec::new(), 0, t));
        assert!(empty.iter().any(|text| text == "No matching variables"));
        assert!(!empty.iter().any(|text| text == "Insert"), "no insert hint with nothing to insert");
    }
}
