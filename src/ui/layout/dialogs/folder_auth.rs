//! The folder auth dialog: the scheme requests in this folder inherit when
//! they choose `Inherit`. `Inherit` defers to the parent folder, then the
//! collection; every other choice, No Auth included, stops the chain here.

use iced::widget::{Space, column, container, row, text_editor};
use iced::{Alignment, Background, Border, Element, Length, Padding};

use crate::app::AppState;
use crate::domain::request::AuthType;
use crate::message::{FolderAuthDialogMsg, Message, SidebarMsg};
use crate::ui::components::{Surface, field};
use crate::ui::components::auth_forms::{
    self, AwsV4Form, AwsV4FormMsg, FormStyle, OAuth2Form, OAuth2FormMsg,
};
use crate::ui::components::scroll;
use crate::ui::styles;
use crate::ui::theme::{
    HAIRLINE, mono, RADIUS_SM, SPACE_MD, SPACE_XS, TEXT_CAPTION, TEXT_SM, Tokens, ui_font_medium,
};
use crate::ui::widgets::font::{pick_list, text, text_input};

use super::{Dialog, cancel, title};

const WIDTH: f32 = 560.0;
const LABEL_WIDTH: f32 = 96.0;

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
        id: "inherit",
        label: "Inherit from parent",
    },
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

fn send(msg: FolderAuthDialogMsg) -> Message {
    Message::Sidebar(SidebarMsg::FolderAuthDialog(msg))
}

fn choice(list: &'static [Choice], id: &str) -> Option<Choice> {
    list.iter().copied().find(|c| c.id == id)
}

pub(in crate::ui::layout) fn folder_auth_dialog(state: &AppState) -> Element<'_, Message> {
    let t = state.tokens();
    let Some(dialog) = &state.sidebar.folder_auth_dialog else {
        return Space::new().into();
    };
    let name = state
        .groups
        .iter()
        .find(|g| g.id == dialog.id)
        .map_or("Folder", |g| g.name.as_str());
    let auth = &dialog.auth;
    let picker = row![
        field_label(t, "Mode"),
        pick_list(
            AUTH_TYPES,
            choice(AUTH_TYPES, auth.auth_type.as_str()),
            |c: Choice| send(FolderAuthDialogMsg::AuthTypeChanged(c.id.to_owned())),
        )
        .text_size(TEXT_SM)
        .padding([5, 10])
        .style(styles::pick_list)
        .width(200),
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center);
    let fields: Element<Message> = match &auth.auth_type {
        AuthType::Bearer => column![
            labeled_input(t, "Token", "Paste a token", &auth.bearer_token, false, |s| send(
                FolderAuthDialogMsg::BearerTokenChanged(s)
            )),
            hint(t, "Sent as  Authorization: Bearer <token>"),
        ]
        .spacing(6)
        .into(),
        AuthType::Basic => column![
            labeled_input(t, "Username", "Username", &auth.basic_user, false, |s| send(
                FolderAuthDialogMsg::BasicUserChanged(s)
            )),
            labeled_input(t, "Password", "Password", &auth.basic_pass, true, |s| send(
                FolderAuthDialogMsg::BasicPassChanged(s)
            )),
            hint(t, "Sent as  Authorization: Basic base64(username:password)"),
        ]
        .spacing(6)
        .into(),
        AuthType::ApiKey => column![
            labeled_input(t, "Key", "e.g. X-API-Key", &auth.api_key_name, false, |s| send(
                FolderAuthDialogMsg::ApiKeyNameChanged(s)
            )),
            labeled_input(t, "Value", "Paste the key", &auth.api_key_value, true, |s| send(
                FolderAuthDialogMsg::ApiKeyValueChanged(s)
            )),
            row![
                field_label(t, "Add to"),
                pick_list(
                    KEY_LOCATIONS,
                    choice(KEY_LOCATIONS, auth.api_key_location.as_str()),
                    |c: Choice| send(FolderAuthDialogMsg::ApiKeyLocationChanged(c.id.to_owned())),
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
            labeled_input(t, "Cookie", "name=value; other=value", &auth.cookie_string, false, |s| {
                send(FolderAuthDialogMsg::CookieStringChanged(s))
            }),
            hint(t, "Sent as the Cookie header on every request in this folder"),
        ]
        .spacing(6)
        .into(),
        AuthType::JwtUser => column![
            labeled_input(t, "Subject", "sub claim, e.g. user-42", &auth.jwt_subject, false, |s| {
                send(FolderAuthDialogMsg::JwtSubjectChanged(s))
            }),
            labeled_input(t, "Secret", "HMAC signing secret", &auth.jwt_secret, true, |s| send(
                FolderAuthDialogMsg::JwtSecretChanged(s)
            )),
            hint(t, "A fresh token is signed for every request (exp = now + 1h)"),
        ]
        .spacing(6)
        .into(),
        AuthType::Wsse => column![
            labeled_input(t, "Username", "Username", &auth.wsse_username, false, |s| send(
                FolderAuthDialogMsg::WsseUsernameChanged(s)
            )),
            labeled_input(t, "Password", "Password", &auth.wsse_password, true, |s| send(
                FolderAuthDialogMsg::WssePasswordChanged(s)
            )),
            hint(t, "Sent as an X-WSSE UsernameToken header, digested fresh for every request"),
        ]
        .spacing(6)
        .into(),
        AuthType::Digest => column![
            labeled_input(t, "Username", "Username", &auth.digest_username, false, |s| send(
                FolderAuthDialogMsg::DigestUsernameChanged(s)
            )),
            labeled_input(t, "Password", "Password", &auth.digest_password, true, |s| send(
                FolderAuthDialogMsg::DigestPasswordChanged(s)
            )),
            hint(t, "Answers the server's 401 Digest challenge (MD5 or SHA-256)"),
        ]
        .spacing(6)
        .into(),
        AuthType::Ntlm => column![
            labeled_input(t, "Username", "Username", &auth.ntlm_username, false, |s| send(
                FolderAuthDialogMsg::NtlmUsernameChanged(s)
            )),
            labeled_input(t, "Password", "Password", &auth.ntlm_password, true, |s| send(
                FolderAuthDialogMsg::NtlmPasswordChanged(s)
            )),
            labeled_input(t, "Domain", "Domain (optional)", &auth.ntlm_domain, false, |s| send(
                FolderAuthDialogMsg::NtlmDomainChanged(s)
            )),
            hint(t, "Runs the NTLMv2 challenge handshake with the server"),
        ]
        .spacing(6)
        .into(),
        AuthType::OAuth2 => scroll::vertical(
            t,
            auth_forms::oauth2_form(
                FormStyle {
                    tokens: t,
                    label_color: t.on_raised.text_muted,
                    hint_color: t.text_subtle,
                    surface: Surface::Raised,
                },
                OAuth2Form::from_collection(auth),
                folder_oauth2_message,
            ),
        )
        .height(Length::Fixed(360.0))
        .into(),
        AuthType::AwsV4 => auth_forms::aws_v4_form(
            FormStyle {
                tokens: t,
                label_color: t.on_raised.text_muted,
                hint_color: t.text_subtle,
                surface: Surface::Raised,
            },
            AwsV4Form::from_collection(auth),
            folder_aws_v4_message,
        ),
        AuthType::Inherit => container(
            text("This folder defers to its parent folder, then the collection.")
                .size(TEXT_SM)
                .color(t.on_raised.text_muted),
        )
        .width(Length::Fill)
        .into(),
        AuthType::None => container(
            text("Requests in this folder that inherit send no credentials.")
                .size(TEXT_SM)
                .color(t.on_raised.text_muted),
        )
        .width(Length::Fill)
        .into(),
    };
    let tags = row![
        field_label(t, "Tags"),
        text_input("smoke, auth", &dialog.tags)
            .on_input(|s| send(FolderAuthDialogMsg::TagsChanged(s)))
            .size(TEXT_SM)
            .padding([6, 10])
            .width(Length::Fill),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    let scripts = column![
        text("Scripts")
            .size(TEXT_SM)
            .font(ui_font_medium())
            .color(t.on_raised.text_muted),
        script_editor(
            t,
            "Pre-request",
            "Runs for every request in this folder and nested folders.",
            &dialog.pre_request_editor,
            |action| send(FolderAuthDialogMsg::PreRequestEdited(action)),
        ),
        script_editor(
            t,
            "Post-response",
            "Runs after the response arrives, ordered by the collection's script flow.",
            &dialog.post_response_editor,
            |action| send(FolderAuthDialogMsg::PostResponseEdited(action)),
        ),
        script_editor(
            t,
            "Tests",
            "Runs after post-response scripts; use test(name, condition).",
            &dialog.tests_editor,
            |action| send(FolderAuthDialogMsg::TestsEdited(action)),
        ),
    ]
    .spacing(SPACE_MD)
    .width(Length::Fill);
    let body_content = column![
        picker,
        Space::new().height(SPACE_XS),
        fields,
        Space::new().height(SPACE_MD),
        tags,
        hint(
            t,
            "Comma-separated; inherited by requests in this folder and used by the collection runner."
        ),
        Space::new().height(SPACE_MD),
        scripts,
    ]
    .spacing(SPACE_MD)
    .width(Length::Fill)
    .padding(Padding {
        top: SPACE_MD,
        ..Padding::ZERO
    });
    let body = scroll::vertical(t, body_content).height(Length::Fixed(480.0));
    Dialog {
        width: WIDTH,
        title: title(t, format!("Folder settings · {name}")),
        subtitle: None,
        body: body.into(),
        footer: vec![cancel(t, "Done", send(FolderAuthDialogMsg::Closed))],
        dismiss: send(FolderAuthDialogMsg::Closed),
    }
    .view(t)
}

fn script_editor<'a>(
    t: &'a Tokens,
    label: &'static str,
    description: &'static str,
    content: &'a text_editor::Content,
    on_action: impl Fn(text_editor::Action) -> Message + 'a,
) -> Element<'a, Message> {
    let editor = text_editor(content)
        .on_action(on_action)
        .font(mono())
        .size(TEXT_SM)
        .height(Length::Fill)
        .padding(SPACE_MD)
        .style(move |_, status| text_editor::Style {
            background: Background::Color(t.surface),
            border: Border {
                color: field::field_border(
                    t,
                    Surface::Canvas,
                    !matches!(status, text_editor::Status::Active | text_editor::Status::Disabled),
                ),
                width: HAIRLINE,
                radius: RADIUS_SM.into(),
            },
            placeholder: t.text_subtle,
            value: t.text,
            selection: field::selection(t),
        });
    column![
        text(label)
            .size(TEXT_SM)
            .font(ui_font_medium())
            .color(t.on_raised.text_muted),
        text(description).size(TEXT_CAPTION).color(t.text_subtle),
        container(editor).height(Length::Fixed(110.0)),
    ]
    .spacing(4)
    .width(Length::Fill)
    .into()
}

fn field_label<'a>(t: &'a Tokens, label: &'static str) -> Element<'a, Message> {
    text(label)
        .size(TEXT_SM)
        .color(t.on_raised.text_muted)
        .width(LABEL_WIDTH)
        .into()
}

fn hint<'a>(t: &'a Tokens, message: &'static str) -> Element<'a, Message> {
    row![
        Space::new().width(LABEL_WIDTH),
        text(message).size(TEXT_CAPTION).color(t.text_subtle),
    ]
    .spacing(8)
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
            .width(Length::Fill),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

fn folder_oauth2_message(msg: OAuth2FormMsg) -> Message {
    use FolderAuthDialogMsg as F;
    send(match msg {
        OAuth2FormMsg::GrantChanged(v) => F::OAuth2GrantChanged(v),
        OAuth2FormMsg::FieldChanged(field, v) => F::OAuth2FieldChanged(field, v),
        OAuth2FormMsg::PlacementChanged(v) => F::OAuth2PlacementChanged(v),
        OAuth2FormMsg::AutoFetchToggled => F::OAuth2AutoFetchToggled,
        OAuth2FormMsg::AutoRefreshToggled => F::OAuth2AutoRefreshToggled,
        OAuth2FormMsg::ExtraParams(a) => F::OAuth2ExtraParams(a),
        OAuth2FormMsg::FetchToken => F::OAuth2FetchToken,
        OAuth2FormMsg::ClearCache => F::OAuth2ClearCache,
    })
}

fn folder_aws_v4_message(msg: AwsV4FormMsg) -> Message {
    send(match msg {
        AwsV4FormMsg::FieldChanged(field, v) => FolderAuthDialogMsg::AwsV4FieldChanged(field, v),
    })
}
