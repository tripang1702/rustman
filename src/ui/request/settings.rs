//! The Settings tab: how this request is sent, over inherited defaults.

use iced::widget::{column, container, row, toggler};
use iced::{Alignment, Background, Element, Length};

use crate::app::AppState;
use crate::message::{Message, RequestMsg};
use crate::state::tabs::RequestTabState;
use crate::ui::components::button::{self as button_component, Size, Variant};
use crate::ui::components::{Surface, field, scroll};
use crate::ui::theme::{
    CONTROL_MD, LINE_MD, LINE_SM, SPACE_LG, SPACE_MD, SPACE_XL, SPACE_XS, TEXT_CAPTION, TEXT_MD,
    TEXT_SM, Tokens, ui_font_medium, line,
};
use crate::ui::widgets::font::{text, text_input};

/// The stock timeout, as the global default in Settings → General.
const DEFAULT_TIMEOUT: u64 = 30_000;
/// The stock redirect limit.
const DEFAULT_MAX_REDIRECTS: usize = 10;
/// Width of the settings dialog's on/off switch, as in Settings.
const TOGGLE_SIZE: f32 = 18.0;
/// Space around the whole page, matching the table tabs.
const PAGE_PADDING: f32 = SPACE_LG;

const HELP: &str = "These settings apply to this request only. Leave them blank to inherit the collection or app defaults.";

pub fn view<'a>(
    tab: &'a RequestTabState,
    state: &'a AppState,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let timeout = input(t, "30000", &tab.timeout_text, 140.0)
        .on_input(|v| Message::Request(RequestMsg::TimeoutChanged(v)));
    let timeout_hint = match tab.timeout_ms {
        Some(ms) => format!("Applied to this request: {ms} ms."),
        None => format!("Using the global timeout ({DEFAULT_TIMEOUT} ms by default)."),
    };

    let follow = switch(
        t,
        tab.follow_redirects.unwrap_or(true),
        Message::Request(RequestMsg::FollowRedirectsToggled),
    );
    let follow_hint = if tab.follow_redirects == Some(false) {
        "3xx responses are shown as they come back, not followed."
    } else {
        "Redirects are followed; turn off to stop at the first 3xx."
    };

    let max_redirects = input(t, "10", &tab.max_redirects_text, 90.0)
        .on_input(|v| Message::Request(RequestMsg::MaxRedirectsChanged(v)));
    let redirects_hint = match tab.max_redirects {
        Some(n) => format!("Follow at most {n} redirects."),
        None => format!("Using the app default ({DEFAULT_MAX_REDIRECTS} redirects)."),
    };

    let encode = switch(
        t,
        tab.encode_url.unwrap_or(false),
        Message::Request(RequestMsg::EncodeUrlToggled),
    );

    let inherited_invalid_certs = state.inherited_accept_invalid_certs(tab);
    let effective_invalid_certs = tab.accept_invalid_certs.unwrap_or(inherited_invalid_certs);
    let mut invalid_certs_control = row![switch(
        t,
        effective_invalid_certs,
        Message::Request(RequestMsg::AcceptInvalidCertsToggled),
    )]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center);
    if tab.accept_invalid_certs.is_some() {
        invalid_certs_control = invalid_certs_control.push(
            button_component::button(t, "Use inherited", Variant::Ghost, Size::Compact)
                .on_press(Message::Request(RequestMsg::AcceptInvalidCertsReset)),
        );
    }
    let invalid_certs_state = if tab.accept_invalid_certs.is_some() {
        "Overrides the inherited setting for this request"
    } else if state.collection_accept_invalid_certs(tab.collection_id()).is_some() {
        "Using the collection setting"
    } else {
        "Using the global setting"
    };
    let invalid_certs_hint = format!(
        "Accept self-signed, internal-CA and mismatched certificates, like curl -k. {invalid_certs_state} (currently {}).",
        if effective_invalid_certs { "On" } else { "Off" }
    );

    let tags = input(t, "smoke, auth", &tab.tags_text, 240.0)
        .on_input(|v| Message::Request(RequestMsg::TagsChanged(v)));

    let rows = column![
        text(HELP).size(TEXT_CAPTION).color(t.text_muted),
        setting_row(t, "Timeout (ms)", timeout_hint, control(timeout)),
        setting_row(
            t,
            "Follow redirects",
            follow_hint.to_owned(),
            control(follow)
        ),
        setting_row(t, "Max redirects", redirects_hint, control(max_redirects)),
        setting_row(
            t,
            "Encode URL",
            "Percent-encode the path and query before sending, as typed in the URL bar.".to_owned(),
            control(encode),
        ),
        setting_row(
            t,
            "Ignore certificate errors",
            invalid_certs_hint,
            control(invalid_certs_control),
        ),
        setting_row(
            t,
            "Tags",
            "Comma-separated. The collection runner filters on these; collection and folder tags are inherited."
                .to_owned(),
            control(tags),
        ),
    ]
    .spacing(SPACE_XL)
    .padding(iced::Padding {
        top: SPACE_LG,
        right: PAGE_PADDING,
        bottom: SPACE_LG,
        left: PAGE_PADDING,
    })
    .width(Length::Fill);

    scroll::vertical(t, rows).height(Length::Fill).into()
}

fn control<'a>(control: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(control.into())
        .height(CONTROL_MD)
        .center_y(CONTROL_MD)
        .into()
}

fn input<'a>(
    t: &'a Tokens,
    placeholder: &'a str,
    value: &'a str,
    width: f32,
) -> iced::widget::TextInput<'a, Message> {
    text_input(placeholder, value)
        .size(TEXT_SM)
        .padding([SPACE_XS + 1.0, SPACE_MD])
        .width(width)
        .style(move |_, s| field::field_on(t, s, Surface::Raised))
}

/// A setting with its label and description on the left and its control on
/// the right, as on the Settings pages.
fn setting_row<'a>(
    t: &'a Tokens,
    label: &'a str,
    description: String,
    control: Element<'a, Message>,
) -> Element<'a, Message> {
    iced::widget::row![
        column![
            text(label)
                .size(TEXT_MD)
                .line_height(line(LINE_MD))
                .font(ui_font_medium())
                .color(t.text),
            text(description)
                .size(TEXT_SM)
                .line_height(line(LINE_SM))
                .color(t.text_muted),
        ]
        .width(Length::Fill),
        control,
    ]
    .spacing(SPACE_XL)
    .align_y(iced::Alignment::Center)
    .into()
}

/// An on/off switch, drawn like the ones on the Settings pages.
fn switch<'a>(t: &'a Tokens, on: bool, message: Message) -> Element<'a, Message> {
    toggler(on)
        .on_toggle(move |_| message.clone())
        .size(TOGGLE_SIZE)
        .style(move |_, status| {
            use iced::widget::toggler::Status;
            let hovered = matches!(status, Status::Hovered { .. });
            toggler::Style {
                background: Background::Color(if on { t.accent_fill } else { t.border_strong }),
                background_border_width: 0.0,
                background_border_color: t.border,
                foreground: Background::Color(if on {
                    t.on_accent
                } else if hovered {
                    t.text
                } else {
                    t.raised
                }),
                foreground_border_width: 0.0,
                foreground_border_color: t.border,
                text_color: None,
                border_radius: None,
                padding_ratio: 0.1,
            }
        })
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_tab_inherits_every_setting() {
        let tab = RequestTabState::new();
        assert_eq!(tab.timeout_ms, None);
        assert_eq!(tab.follow_redirects, None);
        assert_eq!(tab.max_redirects, None);
        assert_eq!(tab.encode_url, None);
        assert_eq!(tab.accept_invalid_certs, None);
    }
}
