use iced::{
    Alignment, Element, Length,
    widget::{Space, button, column, container, row},
};

use crate::{
    domain::request::AuthType,
    message::{Message, RequestMsg},
    state::tabs::RequestTabState,
    ui::{
        components::auth_forms::{
            self, AwsV4Form, AwsV4FormMsg, FormStyle, OAuth2Form, OAuth2FormMsg,
        },
        components::{Surface, scroll},
        icons::{self, eye, eye_closed},
        styles::{self, tip},
        theme::{ICON_SM, Palette, TEXT_CAPTION, TEXT_MD, TEXT_SM},
    },
};
use crate::ui::widgets::font::{pick_list, text, text_input};

/// Width of the label column, so every field lines up.
const LABEL_WIDTH: f32 = 96.0;

/// A pick-list entry: the stored id (`AuthType::as_str`, what
/// `AuthTypeChanged` parses) plus the label people read. The list used to
/// show the raw ids — "apikey", "jwt-user" — straight from the enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Choice {
    id: &'static str,
    label: &'static str,
}

impl std::fmt::Display for Choice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label)
    }
}

const AUTH_TYPES: &[Choice] = &[
    Choice {
        id: "none",
        label: "No Auth",
    },
    Choice {
        id: "inherit",
        label: "Inherit from parent",
    },
    Choice {
        id: "bearer",
        label: "Bearer Token",
    },
    Choice {
        id: "basic",
        label: "Basic Auth",
    },
    Choice {
        id: "apikey",
        label: "API Key",
    },
    Choice {
        id: "jwt-user",
        label: "JWT (HS256)",
    },
    Choice {
        id: "cookie",
        label: "Cookie",
    },
    Choice {
        id: "wsse",
        label: "WSSE",
    },
    Choice {
        id: "digest",
        label: "Digest Auth",
    },
    Choice {
        id: "ntlm",
        label: "NTLM",
    },
    Choice {
        id: "oauth2",
        label: "OAuth 2.0",
    },
    Choice {
        id: "awsv4",
        label: "AWS SigV4",
    },
];

const KEY_LOCATIONS: &[Choice] = &[
    Choice {
        id: "header",
        label: "Header",
    },
    Choice {
        id: "query",
        label: "Query Params",
    },
];

fn choice(list: &'static [Choice], id: &str) -> Option<Choice> {
    list.iter().copied().find(|c| c.id == id)
}

pub fn view<'a>(tab: &'a RequestTabState, state: &'a crate::app::AppState) -> Element<'a, Message> {
    let type_picker = row![
        field_label("Type"),
        pick_list(
            AUTH_TYPES,
            choice(AUTH_TYPES, tab.auth_type.as_str()),
            |c: Choice| Message::Request(RequestMsg::AuthTypeChanged(c.id.to_owned()))
        )
        .text_size(TEXT_SM)
        .padding([5, 10])
        .style(styles::pick_list)
        .width(180),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let fields: Element<Message> = match &tab.auth_type {
        AuthType::Bearer => column![
            labeled_input("Token", "Paste a token", &tab.bearer_token, |s| {
                Message::Request(RequestMsg::BearerTokenChanged(s))
            }),
            hint("Sent as  Authorization: Bearer <token>"),
        ]
        .spacing(6)
        .into(),

        AuthType::Basic => {
            let (eye_icon, eye_tip) = if tab.show_basic_pass {
                (eye_closed(), "Hide password")
            } else {
                (eye(), "Show password")
            };

            column![
                labeled_input("Username", "Username", &tab.basic_user, |s| {
                    Message::Request(RequestMsg::BasicUserChanged(s))
                }),
                row![
                    labeled_input_secure(
                        "Password",
                        "Password",
                        &tab.basic_pass,
                        !tab.show_basic_pass,
                        |s| { Message::Request(RequestMsg::BasicPassChanged(s)) }
                    ),
                    tip(
                        button(eye_icon.size(ICON_SM).color(Palette::text_muted()))
                            .on_press_maybe((!tab.basic_pass.is_empty()).then_some(
                                Message::Request(RequestMsg::ToggleBasicPassVisibility)
                            ))
                            .style(styles::ghost_button)
                            .padding(6),
                        eye_tip,
                    ),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
                hint("Sent as  Authorization: Basic base64(username:password)"),
            ]
            .spacing(6)
            .into()
        }

        AuthType::ApiKey => column![
            labeled_input("Key", "e.g. X-API-Key", &tab.api_key_name, |s| {
                Message::Request(RequestMsg::ApiKeyNameChanged(s))
            }),
            labeled_input("Value", "Paste the key", &tab.api_key_value, |s| {
                Message::Request(RequestMsg::ApiKeyValueChanged(s))
            }),
            row![
                field_label("Add to"),
                pick_list(
                    KEY_LOCATIONS,
                    choice(KEY_LOCATIONS, tab.api_key_location.as_str()),
                    |c: Choice| Message::Request(RequestMsg::ApiKeyLocationChanged(
                        c.id.to_owned()
                    ))
                )
                .text_size(TEXT_SM)
                .padding([5, 10])
                .style(styles::pick_list)
                .width(180),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ]
        .spacing(6)
        .into(),

        AuthType::Cookie => column![
            labeled_input(
                "Cookie",
                "name=value; other=value",
                &tab.cookie_string,
                |s| { Message::Request(RequestMsg::CookieStringChanged(s)) }
            ),
            hint("Sent as the Cookie header on every request from this tab"),
        ]
        .spacing(6)
        .into(),

        AuthType::JwtUser => column![
            labeled_input("Subject", "sub claim, e.g. user-42", &tab.jwt_subject, |s| {
                Message::Request(RequestMsg::JwtSubjectChanged(s))
            }),
            labeled_input("Secret", "HMAC signing secret", &tab.jwt_secret, |s| {
                Message::Request(RequestMsg::JwtSecretChanged(s))
            }),
            row![
                field_label("Algorithm"),
                pick_list(&["HS256"][..], Some(tab.jwt_algo.as_str()), |s| {
                    Message::Request(RequestMsg::JwtAlgoChanged(s.to_owned()))
                })
                .text_size(TEXT_SM)
                .padding([5, 10])
                .style(styles::pick_list)
                .width(120),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            hint("A fresh token is signed for every request (exp = now + 1h)"),
        ]
        .spacing(6)
        .into(),

        AuthType::Wsse => column![
            labeled_input("Username", "Username", &tab.wsse_username, |s| {
                Message::Request(RequestMsg::WsseUsernameChanged(s))
            }),
            labeled_input_secure("Password", "Password", &tab.wsse_password, true, |s| {
                Message::Request(RequestMsg::WssePasswordChanged(s))
            }),
            hint("Sent as an X-WSSE UsernameToken header, digested fresh for every request"),
        ]
        .spacing(6)
        .into(),

        AuthType::Digest => column![
            labeled_input("Username", "Username", &tab.digest_username, |s| {
                Message::Request(RequestMsg::DigestUsernameChanged(s))
            }),
            labeled_input_secure("Password", "Password", &tab.digest_password, true, |s| {
                Message::Request(RequestMsg::DigestPasswordChanged(s))
            }),
            hint("Answers the server's 401 Digest challenge (MD5 or SHA-256)"),
        ]
        .spacing(6)
        .into(),

        AuthType::Ntlm => column![
            labeled_input("Username", "Username", &tab.ntlm_username, |s| {
                Message::Request(RequestMsg::NtlmUsernameChanged(s))
            }),
            labeled_input_secure("Password", "Password", &tab.ntlm_password, true, |s| {
                Message::Request(RequestMsg::NtlmPasswordChanged(s))
            }),
            labeled_input("Domain", "Domain (optional)", &tab.ntlm_domain, |s| {
                Message::Request(RequestMsg::NtlmDomainChanged(s))
            }),
            hint("Runs the NTLMv2 challenge handshake with the server"),
        ]
        .spacing(6)
        .into(),

        AuthType::OAuth2 => auth_forms::oauth2_form(
            FormStyle {
                tokens: state.tokens(),
                label_color: state.tokens().text_muted,
                hint_color: state.tokens().text_subtle,
                surface: Surface::Canvas,
            },
            OAuth2Form::from_tab(tab),
            oauth2_message,
        ),

        AuthType::AwsV4 => auth_forms::aws_v4_form(
            FormStyle {
                tokens: state.tokens(),
                label_color: state.tokens().text_muted,
                hint_color: state.tokens().text_subtle,
                surface: Surface::Canvas,
            },
            AwsV4Form::from_tab(tab),
            aws_v4_message,
        ),

        AuthType::Inherit => no_auth_with(
            "This request inherits authorization from its folder or collection",
            "Pick a type above to override it for this request only.",
        ),

        AuthType::None => no_auth(),
    };

    let banner = if tab.auth_type == AuthType::Inherit {
        inherit_banner(tab, state)
    } else {
        None
    };
    let col = match banner {
        Some(banner) => column![type_picker, banner, fields].spacing(10),
        None => column![type_picker, fields].spacing(10),
    };

    scroll::vertical(state.tokens(), container(col).padding([12, 14]).width(Length::Fill))
        .height(Length::Fill)
        .into()
}

fn oauth2_message(msg: OAuth2FormMsg) -> Message {
    use RequestMsg as R;
    Message::Request(match msg {
        OAuth2FormMsg::GrantChanged(v) => R::OAuth2GrantChanged(v),
        OAuth2FormMsg::FieldChanged(field, v) => R::OAuth2FieldChanged(field, v),
        OAuth2FormMsg::PlacementChanged(v) => R::OAuth2PlacementChanged(v),
        OAuth2FormMsg::AutoFetchToggled => R::OAuth2AutoFetchToggled,
        OAuth2FormMsg::AutoRefreshToggled => R::OAuth2AutoRefreshToggled,
        OAuth2FormMsg::ExtraParams(a) => R::OAuth2ExtraParams(a),
        OAuth2FormMsg::FetchToken => R::OAuth2FetchToken,
        OAuth2FormMsg::ClearCache => R::OAuth2ClearCache,
    })
}

fn aws_v4_message(msg: AwsV4FormMsg) -> Message {
    Message::Request(match msg {
        AwsV4FormMsg::FieldChanged(field, v) => RequestMsg::AwsV4FieldChanged(field, v),
    })
}

/// Where this request's inherited auth actually comes from, resolved the
/// same way the send path resolves it.
fn inherit_banner<'a>(tab: &'a RequestTabState, state: &'a crate::app::AppState) -> Option<Element<'a, Message>> {
    use rustman_core::domain::model::{AuthKind, AuthSource, resolve_auth};
    let request = tab.to_request().auth;
    let mut folders: Vec<(String, rustman_core::domain::model::AuthSettings)> = Vec::new();
    let mut current = tab.saved_group_id.as_deref();
    for _ in 0..=state.groups.len() {
        let id = current?;
        let group = state.groups.iter().find(|g| g.id == id)?;
        if let Some(auth) = &group.auth {
            folders.push((group.id.clone(), auth.to_auth_settings()));
        }
        if group.parent_is_collection {
            break;
        }
        current = Some(group.parent_id.as_str());
    }
    let collection = tab.saved_as.as_ref().and_then(|(id, _)| {
        state
            .collections
            .iter()
            .find(|c| &c.id == id)
            .map(|c| c.settings_or_default().auth.to_auth_settings())
    });
    let folder_refs: Vec<(&str, &rustman_core::domain::model::AuthSettings)> = folders
        .iter()
        .map(|(id, auth)| (id.as_str(), auth))
        .collect();
    let (_auth, source) = resolve_auth(&request, &folder_refs, collection.as_ref());
    let scheme = |kind: &AuthKind| match kind {
        AuthKind::None => "No Auth",
        AuthKind::Basic => "Basic Auth",
        AuthKind::Bearer => "Bearer Token",
        AuthKind::ApiKey => "API Key",
        AuthKind::Cookie => "Cookie",
        AuthKind::Jwt => "JWT (HS256)",
        AuthKind::Wsse => "WSSE",
        AuthKind::OAuth2 => "OAuth 2.0",
        AuthKind::AwsV4 => "AWS SigV4",
        AuthKind::Digest => "Digest Auth",
        AuthKind::Ntlm => "NTLM",
        AuthKind::Inherit => "Inherit",
    };
    let banner_text = match &source {
        AuthSource::Folder(id) => {
            let name = state.groups.iter().find(|g| &g.id == id).map_or(id.as_str(), |g| g.name.as_str());
            let kind = folders.iter().find(|(fid, _)| fid == id).map(|(_, a)| a.active.clone()).unwrap_or_default();
            format!("Inheriting {} from folder \u{201c}{name}\u{201d}", scheme(&kind))
        }
        AuthSource::Collection => match collection.as_ref().map(|a| &a.active) {
            Some(AuthKind::None) => "No parent sets auth — this request sends no credentials".to_owned(),
            Some(kind) => format!("Inheriting {} from the collection", scheme(kind)),
            None => "No parent sets auth — this request sends no credentials".to_owned(),
        },
        AuthSource::Request => "This request's own auth".to_owned(),
    };
    Some(
        container(text(banner_text).size(TEXT_SM).color(Palette::text_muted()))
            .padding([8, 10])
            .width(Length::Fill)
            .into(),
    )
}

/// The "No Auth" state: a short explanation instead of a blank panel.
fn no_auth() -> Element<'static, Message> {
    no_auth_with(
        "This request does not use authorization",
        "Pick a type above to add a bearer token, basic auth, an API key, a signed JWT or a cookie.",
    )
}

fn no_auth_with(title: &'static str, detail: &'static str) -> Element<'static, Message> {
    container(
        column![
            icons::lock().size(20).color(Palette::text_subtle()),
            Space::new().height(crate::ui::theme::SPACE_XS),
            text(title).size(TEXT_MD).color(Palette::text_muted()),
            text(detail)
                .size(TEXT_CAPTION)
                .color(Palette::text_subtle())
                .align_x(Alignment::Center),
        ]
        .spacing(4)
        .max_width(420)
        .align_x(Alignment::Center),
    )
    .padding([24, 8])
    .center_x(Length::Fill)
    .into()
}

fn field_label(label: &'static str) -> Element<'static, Message> {
    text(label)
        .size(TEXT_SM)
        .color(Palette::text_muted())
        .width(LABEL_WIDTH)
        .into()
}

fn hint(message: &'static str) -> Element<'static, Message> {
    row![
        Space::new().width(LABEL_WIDTH),
        text(message)
            .size(TEXT_CAPTION)
            .color(Palette::text_subtle()),
    ]
    .spacing(8)
    .into()
}

fn labeled_input<'a>(
    label: &'static str,
    placeholder: &'static str,
    value: &'a str,
    on_input: impl Fn(String) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    labeled_input_secure(label, placeholder, value, false, on_input)
}

fn labeled_input_secure<'a>(
    label: &'static str,
    placeholder: &'static str,
    value: &'a str,
    secure: bool,
    on_input: impl Fn(String) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    row![
        field_label(label),
        text_input(placeholder, value)
            .on_input(on_input)
            .on_paste(move |s| on_input(s).pasted())
            .secure(secure)
            .size(TEXT_SM)
            .padding([6, 10])
            .width(Length::Fill)
            .style(styles::field_input),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

#[cfg(test)]
mod tests {
    use super::{AUTH_TYPES, KEY_LOCATIONS};

    /// The pick list hands `Choice::id` to the parsers; every id must round-
    /// trip, or picking an entry would silently select something else.
    #[test]
    fn every_choice_id_round_trips_through_the_parsers() {
        for c in AUTH_TYPES {
            let parsed: crate::domain::request::AuthType = c.id.parse().unwrap();
            assert_eq!(parsed.as_str(), c.id, "{}", c.label);
        }
        for c in KEY_LOCATIONS {
            let parsed: crate::domain::request::ApiKeyLocation = c.id.parse().unwrap();
            assert_eq!(parsed.as_str(), c.id, "{}", c.label);
        }
    }
}
