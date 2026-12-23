//! The collection Auth tab: one scheme applied to requests that choose
//! "Inherit from Collection".

use iced::widget::{Space, column, container, row};
use iced::{Alignment, Element, Length};

use crate::state::collection_page::CollectionPageState;
use crate::domain::request::AuthType;
use crate::message::{CollectionMsg, Message};
use crate::ui::components::auth_forms::{
    self, AwsV4Form, AwsV4FormMsg, FormStyle, OAuth2Form, OAuth2FormMsg,
};
use crate::ui::components::{Surface, field, scroll};
use crate::ui::icons;
use crate::ui::styles;
use crate::ui::theme::{
    SPACE_LG, SPACE_MD, SPACE_XL, SPACE_XS, TEXT_CAPTION, TEXT_LG, TEXT_MD, TEXT_SM, Tokens,
    ui_font_medium,
};
use crate::ui::widgets::font::{pick_list, text, text_input};

const LABEL_WIDTH: f32 = 96.0;
const CONTENT_WIDTH: f32 = 720.0;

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

pub fn view<'a>(page: &'a CollectionPageState, t: &'a Tokens) -> Element<'a, Message> {
    let auth = &page.draft.auth;
    let picker = row![
        field_label(t, "Mode"),
        pick_list(
            AUTH_TYPES,
            choice(AUTH_TYPES, auth.auth_type.as_str()),
            |c: Choice| Message::Collection(CollectionMsg::AuthTypeChanged(c.id.to_owned()))
        )
        .text_size(TEXT_SM)
        .padding([5, 10])
        .style(styles::pick_list)
        .width(200),
        if auth.is_configured() {
            text("Active")
                .size(TEXT_CAPTION)
                .color(t.accent_text)
        } else {
            text("Off")
                .size(TEXT_CAPTION)
                .color(t.text_subtle)
        },
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center);

    let fields: Element<Message> = match &auth.auth_type {
        AuthType::Bearer => column![
            labeled_input(
                t,
                "Token",
                "Paste a token",
                &auth.bearer_token,
                false,
                |s| Message::Collection(CollectionMsg::BearerTokenChanged(s)),
            ),
            hint(t, "Sent as  Authorization: Bearer <token>"),
        ]
        .spacing(6)
        .into(),

        AuthType::Basic => column![
            labeled_input(
                t,
                "Username",
                "Username",
                &auth.basic_user,
                false,
                |s| Message::Collection(CollectionMsg::BasicUserChanged(s)),
            ),
            labeled_input(
                t,
                "Password",
                "Password",
                &auth.basic_pass,
                true,
                |s| Message::Collection(CollectionMsg::BasicPassChanged(s)),
            ),
            hint(t, "Sent as  Authorization: Basic base64(username:password)"),
        ]
        .spacing(6)
        .into(),

        AuthType::ApiKey => column![
            labeled_input(
                t,
                "Key",
                "e.g. X-API-Key",
                &auth.api_key_name,
                false,
                |s| Message::Collection(CollectionMsg::ApiKeyNameChanged(s)),
            ),
            labeled_input(
                t,
                "Value",
                "Paste the key",
                &auth.api_key_value,
                true,
                |s| Message::Collection(CollectionMsg::ApiKeyValueChanged(s)),
            ),
            row![
                field_label(t, "Add to"),
                pick_list(
                    KEY_LOCATIONS,
                    choice(KEY_LOCATIONS, auth.api_key_location.as_str()),
                    |c: Choice| Message::Collection(CollectionMsg::ApiKeyLocationChanged(
                        c.id.to_owned()
                    ))
                )
                .text_size(TEXT_SM)
                .padding([5, 10])
                .style(styles::pick_list)
                .width(200),
            ]
            .spacing(SPACE_MD)
            .align_y(Alignment::Center),
        ]
        .spacing(6)
        .into(),

        AuthType::Cookie => column![
            labeled_input(
                t,
                "Cookie",
                "name=value; other=value",
                &auth.cookie_string,
                false,
                |s| Message::Collection(CollectionMsg::CookieStringChanged(s)),
            ),
            hint(t, "Sent as the Cookie header on every request in this collection"),
        ]
        .spacing(6)
        .into(),

        AuthType::JwtUser => column![
            labeled_input(
                t,
                "Subject",
                "sub claim, e.g. user-42",
                &auth.jwt_subject,
                false,
                |s| Message::Collection(CollectionMsg::JwtSubjectChanged(s)),
            ),
            labeled_input(
                t,
                "Secret",
                "HMAC signing secret",
                &auth.jwt_secret,
                true,
                |s| Message::Collection(CollectionMsg::JwtSecretChanged(s)),
            ),
            row![
                field_label(t, "Algorithm"),
                pick_list(&["HS256"][..], Some(auth.jwt_algo.as_str()), |_: &str| {
                    Message::Collection(CollectionMsg::AuthTypeChanged("jwt-user".to_owned()))
                })
                .text_size(TEXT_SM)
                .padding([5, 10])
                .style(styles::pick_list)
                .width(130),
            ]
            .spacing(SPACE_MD)
            .align_y(Alignment::Center),
            hint(t, "A fresh token is signed for every request (exp = now + 1h)"),
        ]
        .spacing(6)
        .into(),

        AuthType::Wsse => column![
            labeled_input(
                t,
                "Username",
                "Username",
                &auth.wsse_username,
                false,
                |s| Message::Collection(CollectionMsg::WsseUsernameChanged(s)),
            ),
            labeled_input(
                t,
                "Password",
                "Password",
                &auth.wsse_password,
                true,
                |s| Message::Collection(CollectionMsg::WssePasswordChanged(s)),
            ),
            hint(t, "Sent as an X-WSSE UsernameToken header, digested fresh for every request"),
        ]
        .spacing(6)
        .into(),

        AuthType::Digest => column![
            labeled_input(
                t,
                "Username",
                "Username",
                &auth.digest_username,
                false,
                |s| Message::Collection(CollectionMsg::DigestUsernameChanged(s)),
            ),
            labeled_input(
                t,
                "Password",
                "Password",
                &auth.digest_password,
                true,
                |s| Message::Collection(CollectionMsg::DigestPasswordChanged(s)),
            ),
            hint(t, "Answers the server's 401 Digest challenge (MD5 or SHA-256)"),
        ]
        .spacing(6)
        .into(),

        AuthType::Ntlm => column![
            labeled_input(
                t,
                "Username",
                "Username",
                &auth.ntlm_username,
                false,
                |s| Message::Collection(CollectionMsg::NtlmUsernameChanged(s)),
            ),
            labeled_input(
                t,
                "Password",
                "Password",
                &auth.ntlm_password,
                true,
                |s| Message::Collection(CollectionMsg::NtlmPasswordChanged(s)),
            ),
            labeled_input(
                t,
                "Domain",
                "Domain (optional)",
                &auth.ntlm_domain,
                false,
                |s| Message::Collection(CollectionMsg::NtlmDomainChanged(s)),
            ),
            hint(t, "Runs the NTLMv2 challenge handshake with the server"),
        ]
        .spacing(6)
        .into(),

        AuthType::OAuth2 => auth_forms::oauth2_form(
            FormStyle {
                tokens: t,
                label_color: t.text_muted,
                hint_color: t.text_subtle,
                surface: Surface::Canvas,
            },
            OAuth2Form::from_collection(auth),
            collection_oauth2_message,
        ),

        AuthType::AwsV4 => auth_forms::aws_v4_form(
            FormStyle {
                tokens: t,
                label_color: t.text_muted,
                hint_color: t.text_subtle,
                surface: Surface::Canvas,
            },
            AwsV4Form::from_collection(auth),
            collection_aws_v4_message,
        ),

        AuthType::Inherit | AuthType::None => no_auth(t),
    };

    let content = column![
        text("Collection authentication")
            .size(TEXT_LG)
            .font(ui_font_medium())
            .color(t.text),
        text("Configures authentication for the whole collection. Requests whose Auth tab is set to Inherit from parent use this scheme.")
            .size(TEXT_SM)
            .color(t.text_muted),
        Space::new().height(SPACE_XS),
        picker,
        Space::new().height(SPACE_XS),
        fields,
    ]
    .spacing(SPACE_MD)
    .width(Length::Fill)
    .max_width(CONTENT_WIDTH)
    .padding(SPACE_XL);

    scroll::vertical(t, content).height(Length::Fill).into()
}

fn no_auth<'a>(t: &'a Tokens) -> Element<'a, Message> {
    container(
        column![
            icons::lock().size(20).color(t.text_subtle),
            Space::new().height(SPACE_XS),
            text("This collection does not add authorization")
                .size(TEXT_MD)
                .color(t.text_muted),
            text("Pick a type above to set a bearer token, basic auth, an API key, a signed JWT or a cookie for inherited requests.")
                .size(TEXT_CAPTION)
                .color(t.text_subtle)
                .align_x(Alignment::Center),
        ]
        .spacing(4)
        .max_width(460)
        .align_x(Alignment::Center),
    )
    .padding([SPACE_LG, 8.0])
    .center_x(Length::Fill)
    .into()
}

fn field_label<'a>(t: &'a Tokens, label: &'static str) -> Element<'a, Message> {
    text(label)
        .size(TEXT_SM)
        .color(t.text_muted)
        .width(LABEL_WIDTH)
        .into()
}

fn hint<'a>(t: &'a Tokens, message: &'static str) -> Element<'a, Message> {
    row![
        Space::new().width(LABEL_WIDTH),
        text(message).size(TEXT_CAPTION).color(t.text_subtle),
    ]
    .spacing(SPACE_MD)
    .into()
}

fn labeled_input<'a>(
    t: &'a Tokens,
    label: &'static str,
    placeholder: &'static str,
    value: &'a str,
    secure: bool,
    on_input: impl Fn(String) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    row![
        field_label(t, label),
        text_input(placeholder, value)
            .on_input(on_input)
            .secure(secure)
            .size(TEXT_SM)
            .padding([6, 10])
            .width(Length::Fill)
            .style(move |_, status| field::field(t, status)),
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center)
    .into()
}

fn collection_oauth2_message(msg: OAuth2FormMsg) -> Message {
    use CollectionMsg as C;
    Message::Collection(match msg {
        OAuth2FormMsg::GrantChanged(v) => C::OAuth2GrantChanged(v),
        OAuth2FormMsg::FieldChanged(field, v) => C::OAuth2FieldChanged(field, v),
        OAuth2FormMsg::PlacementChanged(v) => C::OAuth2PlacementChanged(v),
        OAuth2FormMsg::AutoFetchToggled => C::OAuth2AutoFetchToggled,
        OAuth2FormMsg::AutoRefreshToggled => C::OAuth2AutoRefreshToggled,
        OAuth2FormMsg::ExtraParams(a) => C::OAuth2ExtraParams(a),
        OAuth2FormMsg::FetchToken => C::OAuth2FetchToken,
        OAuth2FormMsg::ClearCache => C::OAuth2ClearCache,
    })
}

fn collection_aws_v4_message(msg: AwsV4FormMsg) -> Message {
    Message::Collection(match msg {
        AwsV4FormMsg::FieldChanged(field, v) => CollectionMsg::AwsV4FieldChanged(field, v),
    })
}
