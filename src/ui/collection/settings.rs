//! Collection → Settings: Presets, Proxy, Client certificates, TLS, HTTP and
//! GraphQL, grouped under General and Protocols as in Bruno.

use iced::widget::{Space, button, checkbox, column, container, row, toggler};
use iced::{Alignment, Background, Border, Element, Length, Padding};

use crate::app::AppState;
use crate::domain::collection::{
    ClientCertificateType, HttpVersionMode, PresetRequestType, ProxyMode,
};
use crate::message::{CollectionMsg, Message};
use crate::state::collection_page::{
    CollectionPageState, CollectionSettingsTab as SettingsTab,
};
use crate::ui::components::{field, scroll, vhairline};
use crate::ui::components::icon_button::{IconSize, icon_button};
use crate::ui::icons;
use crate::ui::styles;
use crate::ui::theme::{
    CONTROL_MD, HAIRLINE, ICON_MD, RADIUS_SM, SPACE_2XL, SPACE_LG, SPACE_MD, SPACE_XL, SPACE_XS,
    TEXT_CAPTION, TEXT_LG, TEXT_MD, TEXT_SM, Tokens, ui_font_medium,
};
use crate::ui::widgets::font::{pick_list, text, text_input};

const NAV_WIDTH: f32 = 208.0;
const FIELD_WIDTH: f32 = 360.0;
const CHECKBOX: f32 = 14.0;
const TOGGLE_SIZE: f32 = 18.0;
const PROXY_PROTOCOLS: &[&str] = &["http", "https", "socks4", "socks5"];

pub(super) fn view<'a>(
    page: &'a CollectionPageState,
    state: &'a AppState,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let body: Element<'a, Message> = match page.settings_tab {
        SettingsTab::Presets => presets(page, state, t),
        SettingsTab::Proxy => proxy(page, t),
        SettingsTab::ClientCertificates => certificates(page, t),
        SettingsTab::Tls => tls(page, state, t),
        SettingsTab::Http => protocols(
            t,
            "HTTP",
            "Choose the HTTP version used by requests in this collection unless a request overrides it.",
            page.draft.request_settings.http_version,
            HttpVersionMode::ALL.to_vec(),
            CollectionMsg::HttpVersionChanged,
        ),
        SettingsTab::Graphql => protocols(
            t,
            "GraphQL",
            "Choose the GraphQL protocol version for requests in this collection unless a request overrides it.",
            page.draft.request_settings.graphql_version,
            HttpVersionMode::ALL.to_vec(),
            CollectionMsg::GraphqlVersionChanged,
        ),
    };
    let content = scroll::vertical(
        t,
        container(body).padding(Padding {
            top: SPACE_XL,
            right: SPACE_2XL,
            bottom: SPACE_2XL,
            left: SPACE_2XL,
        }),
    )
    .height(Length::Fill);
    row![nav(page, t), vhairline(t), container(content).width(Length::Fill).height(Length::Fill)]
        .height(Length::Fill)
        .into()
}

fn nav<'a>(page: &'a CollectionPageState, t: &'a Tokens) -> Element<'a, Message> {
    let mut list = column![].spacing(2.0);
    let general = [
        (SettingsTab::Presets, "Presets", has_preset(page)),
        (SettingsTab::Proxy, "Proxy", has_proxy(page)),
        (
            SettingsTab::ClientCertificates,
            "Client certificates",
            !page.draft.client_certificates.is_empty(),
        ),
        (SettingsTab::Tls, "TLS", page.draft.accept_invalid_certs.is_some()),
    ];
    let protocols = [
        (
            SettingsTab::Http,
            "HTTP",
            page.draft.request_settings.http_version != HttpVersionMode::Inherit,
        ),
        (
            SettingsTab::Graphql,
            "GraphQL",
            page.draft.request_settings.graphql_version != HttpVersionMode::Inherit,
        ),
    ];
    for (heading, items) in [("General", general.as_slice()), ("Protocols", protocols.as_slice())] {
        list = list.push(
            container(text(heading).size(TEXT_CAPTION).font(ui_font_medium()).color(t.text_subtle))
                .padding(Padding {
                    top: SPACE_LG,
                    bottom: SPACE_XS,
                    left: SPACE_MD,
                    ..Padding::ZERO
                }),
        );
        for &(tab, label, configured) in items {
            list = list.push(nav_item(t, tab, label, configured, page.settings_tab == tab));
        }
    }
    container(list)
        .width(NAV_WIDTH - HAIRLINE)
        .height(Length::Fill)
        .padding(Padding {
            top: SPACE_XL,
            right: SPACE_MD,
            bottom: SPACE_XL,
            left: SPACE_MD,
        })
        .into()
}

fn nav_item<'a>(
    t: &'a Tokens,
    tab: SettingsTab,
    label: &'static str,
    configured: bool,
    active: bool,
) -> Element<'a, Message> {
    let icon = match tab {
        SettingsTab::Presets => icons::settings(),
        SettingsTab::Proxy => icons::network(),
        SettingsTab::ClientCertificates => icons::lock(),
        SettingsTab::Tls => icons::shield_alert(),
        SettingsTab::Http => icons::globe(),
        SettingsTab::Graphql => icons::braces(),
    };
    let mut content = row![
        icon.size(ICON_MD).color(if active { t.accent_text } else { t.text_muted }),
        text(label).size(TEXT_SM).color(if active { t.text } else { t.text_muted }),
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center);
    if configured {
        content = content.push(Space::new().width(Length::Fill)).push(
            container(Space::new().width(6).height(6))
                .style(move |_| container::Style {
                    background: Some(Background::Color(t.accent)),
                    border: Border {
                        radius: 3.0.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
        );
    }
    button(container(content).center_y(Length::Fill))
        .on_press(Message::Collection(CollectionMsg::SettingsTabSelected(tab)))
        .width(Length::Fill)
        .height(CONTROL_MD + SPACE_XS)
        .padding([0.0, SPACE_MD])
        .style(move |_, status| {
            use iced::widget::button::Status;
            let hovered = matches!(status, Status::Hovered | Status::Pressed);
            iced::widget::button::Style {
                background: if active {
                    Some(Background::Color(t.accent_soft))
                } else {
                    hovered.then_some(Background::Color(t.hover))
                },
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

fn has_preset(page: &CollectionPageState) -> bool {
    page.draft.presets != Default::default() || !page.draft.env_file.trim().is_empty()
}

fn has_proxy(page: &CollectionPageState) -> bool {
    page.draft.proxy != Default::default()
}

fn heading<'a>(t: &'a Tokens, title: &'static str, description: &'static str) -> Element<'a, Message> {
    column![
        text(title).size(TEXT_LG).font(ui_font_medium()).color(t.text),
        text(description).size(TEXT_SM).color(t.text_muted),
    ]
    .spacing(SPACE_XS)
    .into()
}

fn form_field<'a>(
    t: &'a Tokens,
    label: &'static str,
    description: &'static str,
    control: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    column![
        text(label).size(TEXT_MD).color(t.text),
        text(description).size(TEXT_SM).color(t.text_muted),
        container(control).padding(Padding {
            top: SPACE_XS,
            ..Padding::ZERO
        }),
    ]
    .spacing(SPACE_XS)
    .width(Length::Fill)
    .into()
}

fn input<'a>(
    t: &'a Tokens,
    placeholder: &'static str,
    value: &'a str,
    secure: bool,
    on_input: impl Fn(String) -> Message + 'a,
) -> Element<'a, Message> {
    text_input(placeholder, value)
        .on_input(on_input)
        .secure(secure)
        .size(TEXT_SM)
        .padding([6, 10])
        .width(Length::Fill)
        .style(move |_, status| field::field(t, status))
        .into()
}

fn picker<'a, T>(
    _t: &'a Tokens,
    options: Vec<T>,
    selected: Option<T>,
    on_selected: impl Fn(T) -> Message + 'a,
) -> Element<'a, Message>
where
    T: Clone + PartialEq + std::fmt::Display + 'a,
{
    pick_list(options, selected, on_selected)
        .text_size(TEXT_SM)
        .padding([5, 10])
        .style(styles::pick_list)
        .width(220)
        .into()
}

fn check<'a>(
    t: &'a Tokens,
    label: &'static str,
    on: bool,
    toggle: Message,
) -> Element<'a, Message> {
    row![
        checkbox(on)
            .on_toggle(move |_| toggle.clone())
            .size(CHECKBOX)
            .spacing(0)
            .style(move |_, status| checkbox_style(t, status)),
        text(label).size(TEXT_SM).color(t.text),
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center)
    .into()
}

fn checkbox_style(t: &Tokens, status: iced::widget::checkbox::Status) -> iced::widget::checkbox::Style {
    use iced::widget::checkbox::Status;
    let checked = matches!(
        status,
        Status::Active { is_checked: true }
            | Status::Hovered { is_checked: true }
            | Status::Disabled { is_checked: true }
    );
    iced::widget::checkbox::Style {
        background: Background::Color(if checked { t.accent_fill } else { t.surface }),
        icon_color: t.on_accent,
        border: Border {
            color: if checked { t.accent_fill } else { t.border_strong },
            width: if checked { 0.0 } else { HAIRLINE },
            radius: 4.0.into(),
        },
        text_color: None,
    }
}

fn add_button<'a>(t: &'a Tokens, label: &'static str, message: Message) -> Element<'a, Message> {
    crate::ui::components::button::button_with_icon(
        t,
        icons::plus(),
        label,
        crate::ui::components::button::Variant::Ghost,
        crate::ui::components::button::Size::Compact,
    )
    .on_press(message)
    .into()
}

fn note<'a>(t: &'a Tokens, message: impl Into<String>) -> Element<'a, Message> {
    container(
        row![
            icons::info().size(ICON_MD).color(t.text_subtle),
            text(message.into()).size(TEXT_CAPTION).color(t.text_subtle),
        ]
        .spacing(SPACE_MD)
        .align_y(Alignment::Center),
    )
    .padding(Padding {
        top: SPACE_MD,
        ..Padding::ZERO
    })
    .into()
}

fn presets<'a>(page: &'a CollectionPageState, state: &'a AppState, t: &'a Tokens) -> Element<'a, Message> {
    let presets = &page.draft.presets;
    #[derive(Clone, PartialEq, Eq)]
    struct EnvChoice {
        value: Option<String>,
        label: String,
    }
    impl std::fmt::Display for EnvChoice {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(&self.label)
        }
    }
    let mut env_choices = vec![EnvChoice {
        value: None,
        label: "None".to_owned(),
    }];
    env_choices.extend(state.environments.iter().map(|env| EnvChoice {
        value: Some(env.name.clone()),
        label: env.name.clone(),
    }));
    let selected_env = env_choices
        .iter()
        .find(|c| c.value == presets.default_environment)
        .cloned();

    column![
        heading(
            t,
            "Presets",
            "Set defaults for new requests and the environment this collection opens with.",
        ),
        Space::new().height(SPACE_MD),
        form_field(
            t,
            "Default request type",
            "Selected by default for new requests in this collection.",
            row![picker(
                t,
                PresetRequestType::ALL.to_vec(),
                Some(presets.request_type),
                |kind| Message::Collection(CollectionMsg::PresetRequestTypeChanged(kind)),
            )],
        ),
        form_field(
            t,
            "Default base URL",
            "Pre-fills the URL field for new requests in this collection.",
            container(
                input(
                    t,
                    "https://api.example.com",
                    &presets.request_url,
                    false,
                    |url| Message::Collection(CollectionMsg::PresetRequestUrlChanged(url)),
                )
            )
            .width(FIELD_WIDTH),
        ),
        form_field(
            t,
            "Default environment",
            "Selected when this collection is first opened or shared.",
            picker(
                t,
                env_choices,
                selected_env,
                |choice: EnvChoice| Message::Collection(CollectionMsg::PresetEnvironmentChanged(choice.value)),
            ),
        ),
        form_field(
            t,
            "Tags",
            "Comma-separated. The collection runner filters on these; folders and requests inherit them.",
            container(
                input(
                    t,
                    "smoke, auth",
                    &page.tags_text,
                    false,
                    |tags| Message::Collection(CollectionMsg::TagsChanged(tags)),
                )
            )
            .width(FIELD_WIDTH),
        ),
        form_field(
            t,
            "Environment file",
            "Path to a .env file, relative to the data directory or the collection file. Loaded at send time as the lowest-precedence layer; {{process.env.X}} still reads the OS environment.",
            container(
                input(
                    t,
                    ".env",
                    &page.draft.env_file,
                    false,
                    |path| Message::Collection(CollectionMsg::EnvFileChanged(path)),
                )
            )
            .width(FIELD_WIDTH),
        ),
    ]
    .spacing(SPACE_XL)
    .into()
}

fn proxy<'a>(page: &'a CollectionPageState, t: &'a Tokens) -> Element<'a, Message> {
    let proxy = &page.draft.proxy;
    let mut fields = column![
        form_field(
            t,
            "Mode",
            "Inherit uses the app's connection settings, Custom overrides them for this collection, Off disables proxying.",
            picker(
                t,
                ProxyMode::ALL.to_vec(),
                Some(proxy.mode),
                |mode| Message::Collection(CollectionMsg::ProxyModeChanged(mode)),
            ),
        ),
    ]
    .spacing(SPACE_XL);
    if proxy.mode == ProxyMode::Custom {
        fields = fields
            .push(form_field(
                t,
                "Protocol",
                "Proxy server protocol.",
                picker(
                    t,
                    PROXY_PROTOCOLS.to_vec(),
                    Some(proxy.protocol.as_str()),
                    |protocol: &str| {
                        Message::Collection(CollectionMsg::ProxyProtocolChanged(protocol.to_owned()))
                    },
                ),
            ))
            .push(form_field(
                t,
                "Hostname",
                "Hostname or IP address of the proxy server.",
                container(input(
                    t,
                    "proxy.internal",
                    &proxy.hostname,
                    false,
                    |v| Message::Collection(CollectionMsg::ProxyHostnameChanged(v)),
                ))
                .width(FIELD_WIDTH),
            ))
            .push(form_field(
                t,
                "Port",
                "Proxy server port.",
                container(input(
                    t,
                    "8080",
                    &proxy.port,
                    false,
                    |v| Message::Collection(CollectionMsg::ProxyPortChanged(v)),
                ))
                .width(140.0),
            ))
            .push(
                check(
                    t,
                    "Proxy authentication",
                    proxy.auth_enabled,
                    Message::Collection(CollectionMsg::ProxyAuthToggled),
                ),
            );
        if proxy.auth_enabled {
            fields = fields
                .push(form_field(
                    t,
                    "Username",
                    "Proxy login username.",
                    container(input(
                        t,
                        "Username",
                        &proxy.username,
                        false,
                        |v| Message::Collection(CollectionMsg::ProxyUsernameChanged(v)),
                    ))
                    .width(FIELD_WIDTH),
                ))
                .push(form_field(
                    t,
                    "Password",
                    "Proxy login password.",
                    container(input(
                        t,
                        "Password",
                        &proxy.password,
                        true,
                        |v| Message::Collection(CollectionMsg::ProxyPasswordChanged(v)),
                    ))
                    .width(FIELD_WIDTH),
                ));
        }
        fields = fields.push(form_field(
            t,
            "Bypass proxy",
            "Comma-separated hosts or domains that should connect directly.",
            container(input(
                t,
                "localhost, 127.0.0.1, *.internal",
                &proxy.bypass_proxy,
                false,
                |v| Message::Collection(CollectionMsg::ProxyBypassChanged(v)),
            ))
            .width(FIELD_WIDTH),
        ));
    }
    column![
        heading(
            t,
            "Proxy",
            "Configure the proxy used for requests in this collection.",
        ),
        Space::new().height(SPACE_MD),
        fields,
        note(
            t,
            "Saved with the collection and applied to its requests, runner runs and source refreshes. Loopback hosts always connect directly.",
        ),
    ]
    .into()
}

fn certificates<'a>(page: &'a CollectionPageState, t: &'a Tokens) -> Element<'a, Message> {
    let certs = &page.draft.client_certificates;
    let mut list = column![].spacing(SPACE_MD);
    for (index, cert) in certs.iter().enumerate() {
        let mut fields = column![
            form_field(
                t,
                "Domain",
                "Hostname the certificate is presented to (wildcards like *.example.com are allowed).",
                container(input(
                    t,
                    "api.example.com",
                    &cert.domain,
                    false,
                    move |v| Message::Collection(CollectionMsg::CertDomainChanged(index, v)),
                ))
                .width(FIELD_WIDTH),
            ),
            form_field(
                t,
                "Certificate type",
                "PEM certificate and key, or a bundled PFX file.",
                picker(
                    t,
                    ClientCertificateType::ALL.to_vec(),
                    Some(cert.cert_type),
                    move |kind| Message::Collection(CollectionMsg::CertTypeChanged(index, kind)),
                ),
            ),
        ]
        .spacing(SPACE_LG);
        match cert.cert_type {
            ClientCertificateType::Cert => {
                fields = fields
                    .push(form_field(
                        t,
                        "Certificate file",
                        "Path to the PEM certificate.",
                        container(input(
                            t,
                            "/path/to/client.crt",
                            &cert.cert_file_path,
                            false,
                            move |v| Message::Collection(CollectionMsg::CertFilePathChanged(index, v)),
                        ))
                        .width(FIELD_WIDTH),
                    ))
                    .push(form_field(
                        t,
                        "Key file",
                        "Path to the private key.",
                        container(input(
                            t,
                            "/path/to/client.key",
                            &cert.key_file_path,
                            false,
                            move |v| Message::Collection(CollectionMsg::CertKeyFilePathChanged(index, v)),
                        ))
                        .width(FIELD_WIDTH),
                    ));
            }
            ClientCertificateType::Pfx => {
                fields = fields.push(form_field(
                    t,
                    "PFX file",
                    "Path to the PFX/PKCS#12 bundle.",
                    container(input(
                        t,
                        "/path/to/client.pfx",
                        &cert.pfx_file_path,
                        false,
                        move |v| Message::Collection(CollectionMsg::CertPfxFilePathChanged(index, v)),
                    ))
                    .width(FIELD_WIDTH),
                ));
            }
        }
        fields = fields
            .push(form_field(
                t,
                "Passphrase",
                "Passphrase for the private key or PFX bundle, if any.",
                container(input(
                    t,
                    "Passphrase",
                    &cert.passphrase,
                    true,
                    move |v| Message::Collection(CollectionMsg::CertPassphraseChanged(index, v)),
                ))
                .width(FIELD_WIDTH),
            ))
            .push(
                check(
                    t,
                    "Disabled",
                    cert.disabled,
                    Message::Collection(CollectionMsg::CertDisabledToggled(index)),
                ),
            );
        let remove = icon_button(t, icons::trash().size(TEXT_SM), IconSize::Small)
            .on_press(Message::Collection(CollectionMsg::CertRemoved(index)));
        let head = row![
            text(format!("Certificate {}", index + 1))
                .size(TEXT_MD)
                .font(ui_font_medium())
                .color(t.text),
            Space::new().width(Length::Fill),
            remove,
        ]
        .align_y(Alignment::Center);
        let card = container(column![head, fields].spacing(SPACE_LG))
            .padding(SPACE_LG)
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(t.surface)),
                border: Border {
                    color: t.border,
                    width: HAIRLINE,
                    radius: RADIUS_SM.into(),
                },
                ..Default::default()
            });
        list = list.push(card);
    }
    column![
        heading(
            t,
            "Client certificates",
            "Attach a client certificate to requests to matching domains.",
        ),
        Space::new().height(SPACE_MD),
        list,
        add_button(
            t,
            "Add certificate",
            Message::Collection(CollectionMsg::CertAdded),
        ),
        note(
            t,
            "Saved with the collection. Client certificates aren't presented by the current HTTP transport yet.",
        ),
    ]
    .spacing(SPACE_MD)
    .into()
}

fn tls<'a>(
    page: &'a CollectionPageState,
    state: &'a AppState,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let global = state.tls_options.accept_invalid_certs;
    let override_value = page.draft.accept_invalid_certs;
    let effective = override_value.unwrap_or(global);
    let mut control = row![switch(
        t,
        effective,
        Message::Collection(CollectionMsg::AcceptInvalidCertsToggled),
    )]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center);
    if override_value.is_some() {
        control = control.push(
            crate::ui::components::button::button(
                t,
                "Use app setting",
                crate::ui::components::button::Variant::Ghost,
                crate::ui::components::button::Size::Compact,
            )
            .on_press(Message::Collection(CollectionMsg::AcceptInvalidCertsReset)),
        );
    }
    let status = match override_value {
        Some(true) => {
            "Overrides Settings → Network & TLS for this collection (currently On). Saving propagates it to every request in this collection."
                .to_owned()
        }
        Some(false) => {
            "Overrides Settings → Network & TLS for this collection (currently Off). Saving propagates it to every request in this collection."
                .to_owned()
        }
        None => format!(
            "Inheriting Settings → Network & TLS (currently {}).",
            if global { "On" } else { "Off" }
        ),
    };
    column![
        heading(
            t,
            "TLS",
            "Control certificate verification for requests in this collection.",
        ),
        Space::new().height(SPACE_MD),
        form_field(
            t,
            "Ignore certificate errors",
            "Accept self-signed, internal-CA and mismatched certificates for requests in this collection, like curl -k.",
            control,
        ),
        note(t, status),
    ]
    .into()
}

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

fn protocols<'a>(
    t: &'a Tokens,
    title: &'static str,
    description: &'static str,
    current: HttpVersionMode,
    options: Vec<HttpVersionMode>,
    message: fn(HttpVersionMode) -> CollectionMsg,
) -> Element<'a, Message> {
    let label = match title {
        "GraphQL" => "GraphQL version",
        _ => "HTTP version",
    };
    column![
        heading(t, title, description),
        Space::new().height(SPACE_MD),
        form_field(
            t,
            label,
            "Inherit keeps the app-wide client behaviour. HTTP/1.1 forces HTTP/1.1 for matching requests.",
            picker(t, options, Some(current), move |mode| {
                Message::Collection(message(mode))
            }),
        ),
        note(
            t,
            if title == "GraphQL" {
                "Saved with the collection for shared-workspace compatibility. GraphQL protocol overrides aren't applied by the current HTTP transport yet."
            } else {
                "Saved with the collection. HTTP version overrides aren't applied by the shared HTTP client yet; use Settings → Network & TLS for an app-wide HTTP/1.1 override."
            },
        ),
    ]
    .into()
}
