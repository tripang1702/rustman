//! The request pane's tab bar. On the Body tab its end holds the Format
//! action and the body-type menu, so the body starts right under the bar.

use iced::widget::{row};
use iced::{Alignment, Element};

use crate::domain::request::BodyType;
use crate::message::{AppMsg, MenuId, Message, RequestMsg, RequestTab};
use crate::state::tabs::RequestTabState;
use crate::ui::components::button::{Size, Variant, button};
use crate::ui::components::icon_button::IconSize;
use crate::ui::components::menu::{self, Align, Entry, Item};
use crate::ui::components::tab_bar::{Tab, TabBar};
use crate::ui::components::{icon_button, tooltip};
use crate::ui::icons;
use crate::ui::theme::{SPACE_XS, TEXT_SM, Tokens};
use crate::ui::widgets::font::text;

const TABS: [(RequestTab, &str); 7] = [
    (RequestTab::Params, "Params"),
    (RequestTab::Headers, "Headers"),
    (RequestTab::Body, "Body"),
    (RequestTab::Auth, "Auth"),
    (RequestTab::Vars, "Vars"),
    (RequestTab::Scripts, "Scripts"),
    (RequestTab::Settings, "Settings"),
];

const BODY_TYPES: [(BodyType, &str); 7] = [
    (BodyType::None, "None"),
    (BodyType::Json, "JSON"),
    (BodyType::Xml, "XML"),
    (BodyType::Text, "Text"),
    (BodyType::FormData, "Multipart Form"),
    (BodyType::FormUrlEncoded, "Form URL Encoded"),
    (BodyType::GraphQL, "GraphQL"),
];

/// Width of the body-type menu panel.
const BODY_MENU_WIDTH: f32 = 200.0;

pub fn view<'a>(tab: &'a RequestTabState, t: &'a Tokens, open_menu: Option<MenuId>) -> Element<'a, Message> {
    let bar = TABS.iter().fold(TabBar::new(t), |bar, (kind, label)| {
        bar.tab(
            Tab::new(label, Message::Request(RequestMsg::TabSelected(kind.clone())))
                .active(&tab.active_request_tab == kind)
                .count(count(tab, kind))
                .dot(body_error_dot(tab, kind, t)),
        )
    });
    match tab.active_request_tab {
        RequestTab::Body => bar.trailing(body_controls(tab, t, open_menu == Some(MenuId::BodyType))),
        RequestTab::Params => bar.trailing(bulk_toggle(t, tab.params_bulk.is_some(), RequestMsg::ParamsBulkToggle)),
        RequestTab::Headers => bar.trailing(bulk_toggle(t, tab.headers_bulk.is_some(), RequestMsg::HeadersBulkToggle)),
        _ => bar,
    }
    .into()
}

/// The rows that will be sent, by the request's own rules: a param needs a
/// key or a value (`?=v` counts), a header needs a name.
fn count(tab: &RequestTabState, kind: &RequestTab) -> usize {
    match kind {
        RequestTab::Params => tab.params.iter().filter(|p| p.enabled && !p.is_blank()).count(),
        RequestTab::Headers => tab.headers.iter().filter(|h| h.enabled && !h.key.is_empty()).count(),
        RequestTab::Vars => tab.request_vars.iter().filter(|v| v.enabled && !v.key.trim().is_empty()).count(),
        _ => 0,
    }
}

/// Red dot on the Body tab while its JSON body has a syntax error.
fn body_error_dot(tab: &RequestTabState, kind: &RequestTab, t: &Tokens) -> Option<iced::Color> {
    (*kind == RequestTab::Body && tab.body_json_error.is_some()).then_some(t.status.error)
}

fn bulk_toggle(t: &Tokens, bulk: bool, msg: RequestMsg) -> Element<'_, Message> {
    let label = if bulk { "Table view" } else { "Bulk edit" };
    button(t, label, Variant::Ghost, Size::Compact)
        .on_press(Message::Request(msg))
        .into()
}

fn body_controls<'a>(tab: &'a RequestTabState, t: &'a Tokens, menu_open: bool) -> Element<'a, Message> {
    let mut controls = row![].spacing(SPACE_XS).align_y(Alignment::Center);
    if tab.body_type == BodyType::Json {
        controls = controls.push(tooltip(
            t,
            icon_button(t, icons::braces(), IconSize::Small)
                .on_press(Message::Request(RequestMsg::FormatBody)),
            "Format JSON",
            None,
        ));
    }
    controls.push(body_type_menu(tab, t, menu_open)).into()
}

fn body_type_menu<'a>(tab: &'a RequestTabState, t: &'a Tokens, open: bool) -> Element<'a, Message> {
    let trigger = menu::trigger(t, text(body_type_label(&tab.body_type)).size(TEXT_SM), open)
        .on_press(Message::App(AppMsg::MenuToggled(MenuId::BodyType)));
    let panel = open.then(|| menu::panel(t, body_type_entries(tab), BODY_MENU_WIDTH));
    tooltip(
        t,
        menu::popover(trigger, panel, Align::End, Message::App(AppMsg::MenuDismissed)),
        "Body type",
        None,
    )
}

fn body_type_entries<'a>(tab: &RequestTabState) -> Vec<Entry<'a, Message>> {
    let mut entries: Vec<Entry<'a, Message>> = Vec::with_capacity(BODY_TYPES.len() + 3);
    for (kind, label) in BODY_TYPES {
        if kind == BodyType::FormData {
            entries.push(Entry::Heading("Form".into()));
        }
        let checked = tab.body_type == kind;
        entries.push(
            Item::new(label, Message::Request(RequestMsg::BodyTypeChanged(kind)))
                .checked(checked)
                .into(),
        );
    }
    if matches!(tab.body_type, BodyType::Json | BodyType::Xml | BodyType::Text) {
        entries.push(Entry::Separator);
        entries.push(
            Item::new("Indent with tabs", Message::Request(RequestMsg::ToggleBodyIndentStyle))
                .checked(tab.body_indent_tabs)
                .into(),
        );
    }
    entries
}

pub fn body_type_label(kind: &BodyType) -> &'static str {
    BODY_TYPES
        .iter()
        .find(|(k, _)| k == kind)
        .map_or("None", |(_, label)| label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_only_rows_that_will_be_sent() {
        let mut tab = RequestTabState::new();
        let row = |key: &str, enabled| crate::domain::request::KeyValue {
            id: key.to_owned(),
            key: key.to_owned(),
            value: String::new(),
            enabled,
        };
        tab.params = vec![row("page", true), row("", true), row("off", false)];
        assert_eq!(count(&tab, &RequestTab::Params), 1);
        assert_eq!(count(&tab, &RequestTab::Body), 0);
    }

    #[test]
    fn every_body_type_has_a_label_and_the_indent_toggle_only_for_text_bodies() {
        let mut tab = RequestTabState::new();
        for (kind, label) in BODY_TYPES {
            assert_eq!(body_type_label(&kind), label);
        }
        tab.body_type = BodyType::FormData;
        assert_eq!(body_type_entries(&tab).len(), BODY_TYPES.len() + 1);
        for kind in [BodyType::Json, BodyType::Xml, BodyType::Text] {
            tab.body_type = kind;
            assert_eq!(body_type_entries(&tab).len(), BODY_TYPES.len() + 2 + 1);
        }
        tab.body_type = BodyType::Json;
        assert!(body_type_entries(&tab).iter().any(|entry| matches!(entry, Entry::Heading(_))));
    }

    #[test]
    fn a_json_error_marks_the_body_tab() {
        let t = crate::ui::theme::Palette::tokens();
        let mut tab = RequestTabState::new();
        assert_eq!(body_error_dot(&tab, &RequestTab::Body, t), None);
        tab.body_json_error = Some("expected `:` at line 1 column 1".into());
        assert_eq!(body_error_dot(&tab, &RequestTab::Body, t), Some(t.status.error));
        assert_eq!(body_error_dot(&tab, &RequestTab::Params, t), None);
    }
}
