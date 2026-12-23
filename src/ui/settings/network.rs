use iced::widget::{button, column, container, row};
use iced::{Alignment, Background, Border, Element, Padding};

use crate::app::AppState;
use crate::domain::proxy::{GlobalProxyMode, PROXY_PROTOCOLS};
use crate::message::{Message, SettingsMsg, TlsOption};
use crate::services::http::TlsPin;
use crate::ui::components::tooltip::tooltip;
use crate::ui::components::{Surface, field};
use crate::ui::icons;
use crate::ui::theme::{
    CONTROL_MD, CONTROL_SM, RADIUS_XS, SPACE_MD, SPACE_XL, SPACE_XS, SPACE_2XL, TEXT_CAPTION,
    TEXT_SM, Tokens,
};
use crate::ui::widgets::font::{pick_list, text, text_input};

use super::{Page, rows, section, setting_row, switch};

const PROXY_FIELD: f32 = 220.0;
const PORT_FIELD: f32 = 110.0;

pub fn view<'a>(state: &'a AppState, t: &'static Tokens) -> Element<'a, Message> {
    let tls = state.tls_options;
    let toggle = |label, hint, on, option| {
        setting_row(t, label, hint, switch(t, on, Message::Settings(SettingsMsg::TlsOptionToggled(option))))
    };
    let mut proxy_rows = vec![
        setting_row(
            t,
            "Mode",
            "System reads HTTP_PROXY, HTTPS_PROXY, ALL_PROXY and NO_PROXY. Custom sends through the server below. Off disables all proxying.",
            picker(
                GlobalProxyMode::ALL.to_vec(),
                Some(state.proxy_settings.mode),
                SettingsMsg::ProxyModeChanged,
            ),
        ),
    ];
    if state.proxy_settings.mode == GlobalProxyMode::Custom {
        let proxy = &state.proxy_settings;
        proxy_rows.push(setting_row(
            t,
            "Protocol",
            "Proxy server protocol. SOCKS is supported through SOCKS4 and SOCKS5.",
            picker(
                PROXY_PROTOCOLS.to_vec(),
                Some(proxy.protocol.as_str()),
                |protocol: &str| SettingsMsg::ProxyProtocolChanged(protocol.to_owned()),
            ),
        ));
        proxy_rows.push(setting_row(
            t,
            "Hostname",
            "Hostname or IP address of the proxy server.",
            input(t, "proxy.example.com", &proxy.hostname, false, PROXY_FIELD, SettingsMsg::ProxyHostnameChanged),
        ));
        proxy_rows.push(setting_row(
            t,
            "Port",
            "Proxy server port, from 1 to 65535.",
            input(t, "8080", &proxy.port, false, PORT_FIELD, SettingsMsg::ProxyPortChanged),
        ));
        proxy_rows.push(setting_row(
            t,
            "Proxy authentication",
            "Send a username and password to the proxy.",
            switch(t, proxy.auth_enabled, Message::Settings(SettingsMsg::ProxyAuthToggled)),
        ));
        if proxy.auth_enabled {
            proxy_rows.push(setting_row(
                t,
                "Username",
                "Proxy login username.",
                input(t, "Username", &proxy.username, false, PROXY_FIELD, SettingsMsg::ProxyUsernameChanged),
            ));
            proxy_rows.push(setting_row(
                t,
                "Password",
                "Proxy login password. Stored in the local session and never exported.",
                input(t, "Password", &proxy.password, true, PROXY_FIELD, SettingsMsg::ProxyPasswordChanged),
            ));
        }
        proxy_rows.push(setting_row(
            t,
            "Bypass proxy",
            "Comma-separated hosts or domains that connect directly. Loopback addresses are always bypassed.",
            input(t, "localhost, 127.0.0.1, *.internal", &proxy.bypass_proxy, false, PROXY_FIELD, SettingsMsg::ProxyBypassChanged),
        ));
    }
    let mut proxy_children = column![rows(t, proxy_rows)].spacing(SPACE_MD);
    if state.proxy_settings.mode == GlobalProxyMode::Custom
        && state.proxy_settings.auth_enabled
        && state
            .proxy_settings
            .protocol
            .trim()
            .eq_ignore_ascii_case("socks4")
    {
        proxy_children = proxy_children.push(text(
            "SOCKS4 proxies don't support username/password authentication.",
        ).size(TEXT_CAPTION).color(t.text_subtle));
    }
    proxy_children = proxy_children.push(text(
        "PAC (automatic proxy configuration) scripts aren't supported.",
    ).size(TEXT_CAPTION).color(t.text_subtle));

    column![
        section(
            t,
            "Proxy",
            "Where requests connect through. A collection can inherit, override or disable this.",
            proxy_children,
        ),
        iced::widget::Space::new().height(SPACE_2XL),
        section(
            t,
            "TLS",
            "Connection-level certificate and protocol checks.",
            rows(
                t,
                vec![
                    toggle(
                        "Send HTTP/1.1 only",
                        "Try this first. Some servers close the connection when offered HTTP/2 instead of declining it.",
                        tls.http1_only,
                        TlsOption::Http1Only,
                    ),
                    toggle(
                        "Ignore certificate errors",
                        "Accept self-signed, internal-CA and mismatched certificates by default, like curl -k. Collections and requests can override this; the status bar warns while the global setting is on.",
                        tls.accept_invalid_certs,
                        TlsOption::AcceptInvalidCerts,
                    ),
                    toggle("Force TLS 1.2", "Pin the handshake to TLS 1.2, for servers that fail on 1.3.", tls.pin == TlsPin::Tls12, TlsOption::ForceTls12),
                    toggle("Force TLS 1.3", "Pin the handshake to TLS 1.3.", tls.pin == TlsPin::Tls13, TlsOption::ForceTls13),
                ],
            ),
        ),
        text("Changes apply to the next request; open connections are dropped.").size(TEXT_SM).color(t.on_raised.text_muted),
    ]
    .spacing(SPACE_XL)
    .into()
}

fn input<'a>(
    t: &'static Tokens,
    placeholder: &'a str,
    value: &'a str,
    secure: bool,
    width: f32,
    on_input: fn(String) -> SettingsMsg,
) -> Element<'a, Message> {
    text_input(placeholder, value)
        .on_input(move |v| Message::Settings(on_input(v)))
        .secure(secure)
        .size(TEXT_SM)
        .padding([SPACE_XS + 1.0, SPACE_MD])
        .width(width)
        .style(move |_, s| field::field_on(t, s, Surface::Raised))
        .into()
}

fn picker<'a, T>(
    options: Vec<T>,
    selected: Option<T>,
    on_selected: impl Fn(T) -> SettingsMsg + 'a,
) -> Element<'a, Message>
where
    T: Clone + PartialEq + std::fmt::Display + 'a,
{
    container(
        pick_list(options, selected, move |value| Message::Settings(on_selected(value)))
            .text_size(TEXT_SM)
            .padding([5, 10])
            .style(crate::ui::styles::pick_list)
            .width(180.0),
    )
    .height(CONTROL_MD)
    .center_y(CONTROL_MD)
    .into()
}

/// The status-bar warning while certificate checks are off. It holds for
/// every request and survives restarts, so it stays in sight until turned
/// off; a click opens this page.
pub fn tls_chip<'a>(state: &AppState, t: &'a Tokens) -> Option<Element<'a, Message>> {
    if !state.tls_options.accept_invalid_certs {
        return None;
    }
    let content = row![
        icons::shield_alert().size(TEXT_SM).color(t.status.error),
        text("TLS checks off").size(TEXT_CAPTION).color(t.text),
    ]
    .spacing(SPACE_XS + 2.0)
    .align_y(Alignment::Center);
    let pill = button(content)
        .height(CONTROL_SM - SPACE_XS)
        .padding(Padding::from([0.0, SPACE_MD]))
        .on_press(Message::Settings(SettingsMsg::PageSelected(Page::Network)))
        .style(move |_, _| button::Style {
            background: Some(Background::Color(t.error_soft)),
            text_color: t.text,
            border: Border {
                radius: RADIUS_XS.into(),
                ..Border::default()
            },
            ..Default::default()
        });
    let tip = "Certificates aren't checked on any request. Click to change it in Network & TLS.";
    Some(container(tooltip(t, pill, tip, None)).padding(Padding { left: SPACE_XS, ..Padding::ZERO }).into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_tls_chip_shows_only_while_certificate_checks_are_off() {
        let dir = crate::test_support::TempDir::new("tls-chip");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let t = state.tokens();
        assert!(super::tls_chip(&state, t).is_none());
        state.tls_options.accept_invalid_certs = true;
        assert!(super::tls_chip(&state, t).is_some());
    }
}
