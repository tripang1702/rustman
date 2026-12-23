//! Shared OAuth 2.0 and AWS SigV4 auth forms, used by the request Auth tab,
//! the collection Auth tab and the folder auth dialog.

use iced::widget::{Space, checkbox, column, row};
use iced::{Alignment, Color, Element, Length};
use rustman_core::domain::collection::CollectionAuth;
use rustman_core::domain::request::{KeyValue, OAuth2Grant, TokenPlacement};

use crate::message::{AwsV4Field, KvField, Message, OAuth2ExtraParamAction, OAuth2Field};
use crate::state::tabs::RequestTabState;
use crate::ui::components::button::{self, Size as ButtonSize, Variant};
use crate::ui::components::icon_button::{IconSize, icon_button};
use crate::ui::components::kv_table;
use crate::ui::components::{Surface, field};
use crate::ui::icons;
use crate::ui::styles;
use crate::ui::theme::{SPACE_MD, TEXT_CAPTION, TEXT_SM, Tokens};
use crate::ui::widgets::font::{pick_list, text, text_input};

const LABEL_WIDTH: f32 = 96.0;
const CHECKBOX: f32 = 14.0;

/// How the shared form paints itself on the surface it sits on.
#[derive(Debug, Clone, Copy)]
pub struct FormStyle<'a> {
    pub tokens: &'a Tokens,
    pub label_color: Color,
    pub hint_color: Color,
    pub surface: Surface,
}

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

const GRANTS: &[Choice] = &[
    Choice {
        id: "client_credentials",
        label: "Client Credentials",
    },
    Choice {
        id: "password",
        label: "Password",
    },
    Choice {
        id: "authorization_code",
        label: "Authorization Code",
    },
];

const PLACEMENTS: &[Choice] = &[
    Choice {
        id: "header",
        label: "Header",
    },
    Choice {
        id: "url",
        label: "URL query param",
    },
];

/// Edits the shared OAuth 2.0 form publishes, for each view to wrap in its
/// own request, collection or folder message.
#[derive(Debug, Clone)]
pub enum OAuth2FormMsg {
    GrantChanged(String),
    FieldChanged(OAuth2Field, String),
    PlacementChanged(String),
    AutoFetchToggled,
    AutoRefreshToggled,
    ExtraParams(OAuth2ExtraParamAction),
    FetchToken,
    ClearCache,
}

/// Edits the shared AWS SigV4 form publishes.
#[derive(Debug, Clone)]
pub enum AwsV4FormMsg {
    FieldChanged(AwsV4Field, String),
}

/// The OAuth 2.0 fields a form renders, borrowed from either model shape.
pub struct OAuth2Form<'a> {
    pub grant: OAuth2Grant,
    pub authorization_url: &'a str,
    pub access_token_url: &'a str,
    pub refresh_token_url: &'a str,
    pub client_id: &'a str,
    pub client_secret: &'a str,
    pub scope: &'a str,
    pub username: &'a str,
    pub password: &'a str,
    pub redirect_uri: &'a str,
    pub token_id: &'a str,
    pub placement: TokenPlacement,
    pub token_prefix: &'a str,
    pub token_param: &'a str,
    pub auto_fetch: bool,
    pub auto_refresh: bool,
    pub access_token: &'a str,
    pub refresh_token: &'a str,
    pub expires_at: i64,
    pub extra_params: &'a [KeyValue],
}

impl<'a> OAuth2Form<'a> {
    pub fn from_tab(tab: &'a RequestTabState) -> Self {
        Self {
            grant: tab.oauth2_grant,
            authorization_url: &tab.oauth2_authorization_url,
            access_token_url: &tab.oauth2_access_token_url,
            refresh_token_url: &tab.oauth2_refresh_token_url,
            client_id: &tab.oauth2_client_id,
            client_secret: &tab.oauth2_client_secret,
            scope: &tab.oauth2_scope,
            username: &tab.oauth2_username,
            password: &tab.oauth2_password,
            redirect_uri: &tab.oauth2_redirect_uri,
            token_id: &tab.oauth2_token_id,
            placement: tab.oauth2_token_placement,
            token_prefix: &tab.oauth2_token_prefix,
            token_param: &tab.oauth2_token_param,
            auto_fetch: tab.oauth2_auto_fetch,
            auto_refresh: tab.oauth2_auto_refresh,
            access_token: &tab.oauth2_access_token,
            refresh_token: &tab.oauth2_refresh_token,
            expires_at: tab.oauth2_expires_at,
            extra_params: &tab.oauth2_extra_params,
        }
    }

    pub fn from_collection(auth: &'a CollectionAuth) -> Self {
        Self {
            grant: auth.oauth2_grant,
            authorization_url: &auth.oauth2_authorization_url,
            access_token_url: &auth.oauth2_access_token_url,
            refresh_token_url: &auth.oauth2_refresh_token_url,
            client_id: &auth.oauth2_client_id,
            client_secret: &auth.oauth2_client_secret,
            scope: &auth.oauth2_scope,
            username: &auth.oauth2_username,
            password: &auth.oauth2_password,
            redirect_uri: &auth.oauth2_redirect_uri,
            token_id: &auth.oauth2_token_id,
            placement: auth.oauth2_token_placement,
            token_prefix: &auth.oauth2_token_prefix,
            token_param: &auth.oauth2_token_param,
            auto_fetch: auth.oauth2_auto_fetch,
            auto_refresh: auth.oauth2_auto_refresh,
            access_token: &auth.oauth2_access_token,
            refresh_token: &auth.oauth2_refresh_token,
            expires_at: auth.oauth2_expires_at,
            extra_params: &auth.oauth2_extra_params,
        }
    }
}

/// The AWS SigV4 fields a form renders, borrowed from either model shape.
pub struct AwsV4Form<'a> {
    pub access_key_id: &'a str,
    pub secret_access_key: &'a str,
    pub session_token: &'a str,
    pub region: &'a str,
    pub service: &'a str,
    pub profile_name: &'a str,
}

impl<'a> AwsV4Form<'a> {
    pub fn from_tab(tab: &'a RequestTabState) -> Self {
        Self {
            access_key_id: &tab.aws_access_key_id,
            secret_access_key: &tab.aws_secret_access_key,
            session_token: &tab.aws_session_token,
            region: &tab.aws_region,
            service: &tab.aws_service,
            profile_name: &tab.aws_profile_name,
        }
    }

    pub fn from_collection(auth: &'a CollectionAuth) -> Self {
        Self {
            access_key_id: &auth.aws_access_key_id,
            secret_access_key: &auth.aws_secret_access_key,
            session_token: &auth.aws_session_token,
            region: &auth.aws_region,
            service: &auth.aws_service,
            profile_name: &auth.aws_profile_name,
        }
    }
}

pub fn oauth2_form<'a>(
    style: FormStyle<'a>,
    f: OAuth2Form<'a>,
    on: impl Fn(OAuth2FormMsg) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    let grant = pick_row(
        style,
        "Grant",
        GRANTS,
        GRANTS.iter().copied().find(|c| c.id == f.grant.as_str()),
        move |c: Choice| on(OAuth2FormMsg::GrantChanged(c.id.to_owned())),
    );
    let placement = pick_row(
        style,
        "Add token to",
        PLACEMENTS,
        PLACEMENTS
            .iter()
            .copied()
            .find(|c| c.id == f.placement.as_str()),
        move |c: Choice| on(OAuth2FormMsg::PlacementChanged(c.id.to_owned())),
    );
    let status = if f.access_token.is_empty() {
        "No access token cached yet".to_owned()
    } else if f.expires_at > 0 {
        let secs = u64::try_from((f.expires_at / 1000).max(0)).unwrap_or(0);
        format!(
            "Access token cached; expires {}",
            rustman_core::time::iso_timestamp_at(secs)
        )
    } else {
        "Access token cached".to_owned()
    };
    let buttons = row![
        Space::new().width(LABEL_WIDTH),
        button::button_on(
            style.tokens,
            style.surface,
            "Get Access Token",
            Variant::Secondary,
            ButtonSize::Compact,
        )
        .on_press(on(OAuth2FormMsg::FetchToken)),
        button::button_on(
            style.tokens,
            style.surface,
            "Clear Cache",
            Variant::Ghost,
            ButtonSize::Compact,
        )
        .on_press(on(OAuth2FormMsg::ClearCache)),
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center);

    let mut col = column![grant];
    if f.grant == OAuth2Grant::AuthorizationCode {
        col = col.push(hint(
            style,
            "Get Access Token opens your browser and listens on the Redirect URI; leave it blank to pick a free localhost port.",
        ));
    }
    col = col
        .push(oauth2_field(
            style,
            on,
            OAuth2Field::AuthorizationUrl,
            "Authorization URL",
            "https://example.com/oauth/authorize",
            f.authorization_url,
            false,
        ))
        .push(oauth2_field(
            style,
            on,
            OAuth2Field::AccessTokenUrl,
            "Access token URL",
            "https://example.com/oauth/token",
            f.access_token_url,
            false,
        ))
        .push(oauth2_field(
            style,
            on,
            OAuth2Field::RefreshTokenUrl,
            "Refresh URL",
            "Defaults to the access token URL",
            f.refresh_token_url,
            false,
        ))
        .push(oauth2_field(
            style,
            on,
            OAuth2Field::ClientId,
            "Client ID",
            "Client ID",
            f.client_id,
            false,
        ))
        .push(oauth2_field(
            style,
            on,
            OAuth2Field::ClientSecret,
            "Client secret",
            "Client secret",
            f.client_secret,
            true,
        ))
        .push(oauth2_field(
            style,
            on,
            OAuth2Field::Scope,
            "Scope",
            "e.g. read write",
            f.scope,
            false,
        ))
        .push(oauth2_field(
            style,
            on,
            OAuth2Field::Username,
            "Username",
            "Resource owner username",
            f.username,
            false,
        ))
        .push(oauth2_field(
            style,
            on,
            OAuth2Field::Password,
            "Password",
            "Resource owner password",
            f.password,
            true,
        ))
        .push(oauth2_field(
            style,
            on,
            OAuth2Field::RedirectUri,
            "Redirect URI",
            "Blank picks a free localhost port",
            f.redirect_uri,
            false,
        ))
        .push(oauth2_field(
            style,
            on,
            OAuth2Field::TokenId,
            "Token ID",
            "Optional token cache name",
            f.token_id,
            false,
        ))
        .push(placement)
        .push(oauth2_field(
            style,
            on,
            OAuth2Field::TokenPrefix,
            "Prefix",
            "Bearer",
            f.token_prefix,
            false,
        ))
        .push(oauth2_field(
            style,
            on,
            OAuth2Field::TokenParam,
            "Param",
            "access_token",
            f.token_param,
            false,
        ))
        .push(check_row(
            style,
            "Auto fetch",
            f.auto_fetch,
            move || on(OAuth2FormMsg::AutoFetchToggled),
        ))
        .push(check_row(
            style,
            "Auto refresh",
            f.auto_refresh,
            move || on(OAuth2FormMsg::AutoRefreshToggled),
        ))
        .push(buttons)
        .push(hint(style, status))
        .push(oauth2_field(
            style,
            on,
            OAuth2Field::AccessToken,
            "Access token",
            "Fetched or pasted token",
            f.access_token,
            true,
        ))
        .push(oauth2_field(
            style,
            on,
            OAuth2Field::RefreshToken,
            "Refresh token",
            "Fetched refresh token",
            f.refresh_token,
            true,
        ))
        .push(hint(
            style,
            "Tokens are cached as secrets and left out of shared files and exports",
        ))
        .push(hint(style, "Extra token params"))
        .push(extra_params(
            style,
            f.extra_params,
            move |a| on(OAuth2FormMsg::ExtraParams(a)),
        ));
    col.spacing(6).into()
}

pub fn aws_v4_form<'a>(
    style: FormStyle<'a>,
    f: AwsV4Form<'a>,
    on: impl Fn(AwsV4FormMsg) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    column![
        aws_v4_field(
            style,
            on,
            AwsV4Field::AccessKeyId,
            "Access key",
            "AKIA…",
            f.access_key_id,
            false,
        ),
        aws_v4_field(
            style,
            on,
            AwsV4Field::SecretAccessKey,
            "Secret key",
            "AWS secret access key",
            f.secret_access_key,
            true,
        ),
        aws_v4_field(
            style,
            on,
            AwsV4Field::SessionToken,
            "Session token",
            "Optional temporary-credential token",
            f.session_token,
            true,
        ),
        aws_v4_field(
            style,
            on,
            AwsV4Field::Region,
            "Region",
            "us-east-1",
            f.region,
            false,
        ),
        aws_v4_field(
            style,
            on,
            AwsV4Field::Service,
            "Service",
            "execute-api",
            f.service,
            false,
        ),
        aws_v4_field(
            style,
            on,
            AwsV4Field::ProfileName,
            "Profile",
            "default",
            f.profile_name,
            false,
        ),
        hint(
            style,
            "Signs every request with AWS Signature Version 4 (method, URL, headers and body)",
        ),
    ]
    .spacing(6)
    .into()
}

fn oauth2_field<'a>(
    style: FormStyle<'a>,
    on: impl Fn(OAuth2FormMsg) -> Message + Copy + 'a,
    which: OAuth2Field,
    label: &'static str,
    placeholder: &'static str,
    value: &'a str,
    secure: bool,
) -> Element<'a, Message> {
    text_row(
        style,
        label,
        placeholder,
        value,
        secure,
        move |s| on(OAuth2FormMsg::FieldChanged(which, s)),
    )
}

fn aws_v4_field<'a>(
    style: FormStyle<'a>,
    on: impl Fn(AwsV4FormMsg) -> Message + Copy + 'a,
    which: AwsV4Field,
    label: &'static str,
    placeholder: &'static str,
    value: &'a str,
    secure: bool,
) -> Element<'a, Message> {
    text_row(
        style,
        label,
        placeholder,
        value,
        secure,
        move |s| on(AwsV4FormMsg::FieldChanged(which, s)),
    )
}

fn field_label<'a>(style: FormStyle<'a>, label: &'static str) -> Element<'a, Message> {
    text(label)
        .size(TEXT_SM)
        .color(style.label_color)
        .width(LABEL_WIDTH)
        .into()
}

fn hint<'a>(style: FormStyle<'a>, message: impl Into<String>) -> Element<'a, Message> {
    row![
        Space::new().width(LABEL_WIDTH),
        text(message.into())
            .size(TEXT_CAPTION)
            .color(style.hint_color),
    ]
    .spacing(SPACE_MD)
    .into()
}

fn text_row<'a>(
    style: FormStyle<'a>,
    label: &'static str,
    placeholder: &'static str,
    value: &'a str,
    secure: bool,
    on_input: impl Fn(String) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    let t = style.tokens;
    let surface = style.surface;
    row![
        field_label(style, label),
        text_input(placeholder, value)
            .on_input(on_input)
            .on_paste(move |s| on_input(s).pasted())
            .secure(secure)
            .size(TEXT_SM)
            .padding([6, 10])
            .width(Length::Fill)
            .style(move |_, status| field::field_on(t, status, surface)),
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center)
    .into()
}

fn pick_row<'a>(
    style: FormStyle<'a>,
    label: &'static str,
    choices: &'static [Choice],
    selected: Option<Choice>,
    on_pick: impl Fn(Choice) -> Message + 'a,
) -> Element<'a, Message> {
    row![
        field_label(style, label),
        pick_list(choices, selected, on_pick)
            .text_size(TEXT_SM)
            .padding([5, 10])
            .style(styles::pick_list)
            .width(200),
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center)
    .into()
}

fn check_row<'a>(
    style: FormStyle<'a>,
    label: &'static str,
    checked: bool,
    on_toggle: impl Fn() -> Message + 'a,
) -> Element<'a, Message> {
    row![
        field_label(style, label),
        checkbox(checked)
            .on_toggle(move |_| on_toggle())
            .size(CHECKBOX),
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center)
    .into()
}

fn extra_params<'a>(
    style: FormStyle<'a>,
    rows_data: &'a [KeyValue],
    on: impl Fn(OAuth2ExtraParamAction) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    let t = style.tokens;
    let surface = style.surface;
    let mut list = column![].spacing(4);
    for r in rows_data {
        let id_toggle = r.id.clone();
        let id_key = r.id.clone();
        let id_value = r.id.clone();
        let id_remove = r.id.clone();
        let key_input = r.id.clone();
        let value_input = r.id.clone();
        let key = text_input("Key", &r.key)
            .id(kv_table::input_id(&r.id, KvField::Key))
            .on_input(move |s| on(OAuth2ExtraParamAction::KeyChanged(key_input.clone(), s)))
            .on_paste(move |s| {
                on(OAuth2ExtraParamAction::KeyChanged(id_key.clone(), s)).pasted()
            })
            .size(TEXT_SM)
            .padding([4, 8])
            .width(Length::Fill)
            .style(move |_, status| field::field_on(t, status, surface));
        let value = text_input("Value", &r.value)
            .id(kv_table::input_id(&r.id, KvField::Value))
            .on_input(move |s| on(OAuth2ExtraParamAction::ValueChanged(value_input.clone(), s)))
            .on_paste(move |s| {
                on(OAuth2ExtraParamAction::ValueChanged(id_value.clone(), s)).pasted()
            })
            .size(TEXT_SM)
            .padding([4, 8])
            .width(Length::Fill)
            .style(move |_, status| field::field_on(t, status, surface));
        let toggle = checkbox(r.enabled)
            .on_toggle(move |_| on(OAuth2ExtraParamAction::Toggled(id_toggle.clone())))
            .size(CHECKBOX);
        let remove = icon_button(t, icons::close().size(TEXT_SM), IconSize::Small)
            .on_press_with(move || on(OAuth2ExtraParamAction::Removed(id_remove.clone())));
        list = list.push(
            row![toggle, key, value, remove]
                .spacing(6)
                .align_y(Alignment::Center),
        );
    }
    let placeholder_key = text_input("Add param", "")
        .on_input(move |s| on(OAuth2ExtraParamAction::Appended(KvField::Key, s)))
        .on_paste(move |s| on(OAuth2ExtraParamAction::Appended(KvField::Key, s)).pasted())
        .size(TEXT_SM)
        .padding([4, 8])
        .width(Length::Fill)
        .style(move |_, status| field::field_on(t, status, surface));
    let placeholder_value = text_input("Value", "")
        .on_input(move |s| on(OAuth2ExtraParamAction::Appended(KvField::Value, s)))
        .on_paste(move |s| on(OAuth2ExtraParamAction::Appended(KvField::Value, s)).pasted())
        .size(TEXT_SM)
        .padding([4, 8])
        .width(Length::Fill)
        .style(move |_, status| field::field_on(t, status, surface));
    list = list.push(
        row![
            Space::new().width(CHECKBOX),
            placeholder_key,
            placeholder_value,
            Space::new().width(crate::ui::theme::CONTROL_LG),
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    );
    row![Space::new().width(LABEL_WIDTH), list]
        .spacing(SPACE_MD)
        .into()
}

#[cfg(test)]
mod tests {
    use super::{GRANTS, PLACEMENTS};
    use rustman_core::domain::request::{OAuth2Grant, TokenPlacement};

    #[test]
    fn every_choice_id_round_trips_through_the_parsers() {
        for c in GRANTS {
            let parsed: OAuth2Grant = c.id.parse().unwrap();
            assert_eq!(parsed.as_str(), c.id, "{}", c.label);
        }
        for c in PLACEMENTS {
            let parsed: TokenPlacement = c.id.parse().unwrap();
            assert_eq!(parsed.as_str(), c.id, "{}", c.label);
        }
    }
}
