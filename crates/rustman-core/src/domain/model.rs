//! The request model: one shape for a request as edited, stored and sent.
//!
//! The settings of every auth scheme and body kind are kept, so switching
//! between them never loses what was typed; [`AuthSettings::effective`] and
//! [`BodySettings::effective`] are the only way to read what is actually
//! sent. On disk a [`Request`] is written as a [`SavedRequest`], byte for
//! byte.

use base64::{Engine as _, engine::general_purpose};
use serde::{Deserialize, Serialize};

use super::collection::SavedRequest;
use super::ids::{CollectionId, GroupId, RequestId};
use super::request::{
    ApiKeyLocation, AuthType, BodyType, FormField, HttpMethod, KeyValue, OAuth2Grant,
    TokenPlacement,
};
use crate::jwt::make_jwt;

/// The only JWT algorithm Rustman signs with.
const JWT_ALGO: &str = "HS256";

/// A request in a collection, a tab or a history entry.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(from = "SavedRequest")]
pub struct Request {
    pub id: RequestId,
    pub collection_id: CollectionId,
    /// The enclosing group, or `None` for a direct child of the collection.
    pub group_id: Option<GroupId>,
    /// Manual order among the siblings that share this request's parent.
    pub sort_order: i64,
    pub name: String,
    pub method: HttpMethod,
    pub url: String,
    pub params: Vec<KeyValue>,
    pub headers: Vec<KeyValue>,
    pub body: BodySettings,
    pub auth: AuthSettings,
    /// What the scripting `cookie()` built-in reads. Not sent.
    pub script_cookies: Vec<KeyValue>,
    pub scripts: Scripts,
    /// Per-request send settings; `None` falls back to the app/CLI default.
    pub timeout_ms: Option<u64>,
    pub follow_redirects: Option<bool>,
    pub max_redirects: Option<usize>,
    pub encode_url: Option<bool>,
    /// Per-request TLS certificate policy; `None` inherits the collection's
    /// setting (and then the app/CLI default).
    pub accept_invalid_certs: Option<bool>,
    /// Variables that apply to this request only.
    pub request_vars: Vec<crate::domain::environment::EnvVariable>,
    /// Tags on the request; carried so saving from a tab keeps them.
    pub tags: Vec<String>,
}

/// The pre-request, post-response and test scripts.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Scripts {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pre_request: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub post_response: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub test: String,
}

impl Scripts {
    pub fn is_empty(&self) -> bool {
        self.pre_request.trim().is_empty()
            && self.post_response.trim().is_empty()
            && self.test.trim().is_empty()
    }
}

/// Which body kind is sent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BodyKind {
    #[default]
    None,
    Json,
    Xml,
    Text,
    Form,
    FormUrlEncoded,
    GraphQl,
}

/// The body as edited: the active kind plus what every kind holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BodySettings {
    pub kind: BodyKind,
    /// The JSON or text body, or the GraphQL query.
    pub text: String,
    /// GraphQL variables as typed (JSON text).
    pub graphql_variables: String,
    /// GraphQL operation to execute when the query names more than one.
    pub graphql_operation: String,
    pub form: Vec<FormField>,
}

/// The body that is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Body<'a> {
    None,
    Json(&'a str),
    Xml(&'a str),
    Text(&'a str),
    Form(&'a [FormField]),
    FormUrlEncoded(&'a [FormField]),
    GraphQl {
        query: &'a str,
        variables: &'a str,
        operation: &'a str,
    },
}

impl BodySettings {
    /// The body of the active kind.
    pub fn effective(&self) -> Body<'_> {
        select_body(
            self.kind,
            &self.text,
            &self.graphql_variables,
            &self.graphql_operation,
            &self.form,
        )
    }
}

fn select_body<'a>(
    kind: BodyKind,
    text: &'a str,
    variables: &'a str,
    operation: &'a str,
    form: &'a [FormField],
) -> Body<'a> {
    match kind {
        BodyKind::None => Body::None,
        BodyKind::Json => Body::Json(text),
        BodyKind::Xml => Body::Xml(text),
        BodyKind::Text => Body::Text(text),
        BodyKind::Form => Body::Form(form),
        BodyKind::FormUrlEncoded => Body::FormUrlEncoded(form),
        BodyKind::GraphQl => Body::GraphQl {
            query: text,
            variables,
            operation,
        },
    }
}

/// Which auth scheme is sent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AuthKind {
    #[default]
    None,
    /// Use the nearest folder's or the collection's auth; resolved before
    /// the request is sent.
    Inherit,
    Basic,
    Bearer,
    ApiKey,
    Cookie,
    Jwt,
    Wsse,
    OAuth2,
    AwsV4,
    Digest,
    Ntlm,
}

/// The auth as edited: the active scheme plus what every scheme holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthSettings {
    pub active: AuthKind,
    pub basic: BasicAuth,
    pub bearer: BearerAuth,
    pub api_key: ApiKeyAuth,
    pub cookie: CookieAuth,
    pub jwt: JwtAuth,
    pub wsse: WsseAuth,
    pub oauth2: OAuth2Settings,
    pub aws_v4: AwsV4Settings,
    pub digest: DigestAuth,
    pub ntlm: NtlmAuth,
}

/// HTTP Basic credentials.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BasicAuth {
    pub user: String,
    pub pass: String,
}

/// A bearer token, sent as `Authorization: Bearer …`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BearerAuth {
    pub token: String,
}

/// An API key sent as a header or a query parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiKeyAuth {
    pub name: String,
    pub value: String,
    pub location: ApiKeyLocation,
}

/// A `Cookie` header value, sent as is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CookieAuth {
    pub cookies: String,
}

/// An HS256 token signed with `secret` for `subject` when sent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JwtAuth {
    pub secret: String,
    pub subject: String,
}

/// A WSSE `UsernameToken`: the password is digested fresh for every send.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WsseAuth {
    pub username: String,
    pub password: String,
}

/// HTTP Digest credentials, answered from the server's 401 challenge.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DigestAuth {
    pub username: String,
    pub password: String,
}

/// NTLM credentials, answered with the `NTLMv2` challenge handshake.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NtlmAuth {
    pub username: String,
    pub password: String,
    pub domain: String,
}

/// A cached OAuth 2.0 token. `expires_at` is milliseconds since the Unix
/// epoch; `0` means the token server gave no lifetime.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OAuth2Token {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: i64,
}

/// OAuth 2.0 settings: the grant, client credentials and cached token.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OAuth2Settings {
    pub grant: OAuth2Grant,
    pub authorization_url: String,
    pub access_token_url: String,
    pub refresh_token_url: String,
    pub client_id: String,
    pub client_secret: String,
    pub scope: String,
    pub username: String,
    pub password: String,
    pub redirect_uri: String,
    pub token_id: String,
    pub placement: TokenPlacement,
    pub token_prefix: String,
    pub token_param: String,
    pub auto_fetch: bool,
    pub auto_refresh: bool,
    pub token: OAuth2Token,
    pub extra_params: Vec<KeyValue>,
}

/// AWS Signature Version 4 settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AwsV4Settings {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: String,
    pub region: String,
    pub service: String,
    pub profile_name: String,
}

/// OAuth 2.0 auth over borrowed (`&str`) or resolved (`String`) text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuth2Auth<S> {
    pub grant: OAuth2Grant,
    pub authorization_url: S,
    pub access_token_url: S,
    pub refresh_token_url: S,
    pub client_id: S,
    pub client_secret: S,
    pub scope: S,
    pub username: S,
    pub password: S,
    pub redirect_uri: S,
    pub token_id: S,
    pub placement: TokenPlacement,
    pub token_prefix: S,
    pub token_param: S,
    pub auto_fetch: bool,
    pub auto_refresh: bool,
    pub token: OAuth2Token,
    pub extra_params: Vec<(S, S)>,
}

/// AWS Signature Version 4 auth over borrowed (`&str`) or resolved (`String`)
/// text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsV4Auth<S> {
    pub access_key_id: S,
    pub secret_access_key: S,
    pub session_token: S,
    pub region: S,
    pub service: S,
    pub profile_name: S,
}

/// The auth that is sent, over borrowed (`&str`) or resolved (`String`) text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Auth<S> {
    None,
    Basic {
        user: S,
        pass: S,
    },
    Bearer {
        token: S,
    },
    ApiKey {
        name: S,
        value: S,
        location: ApiKeyLocation,
    },
    Cookie {
        cookies: S,
    },
    Jwt {
        secret: S,
        subject: S,
    },
    Wsse {
        username: S,
        password: S,
    },
    OAuth2(OAuth2Auth<S>),
    AwsV4(AwsV4Auth<S>),
    Digest {
        username: S,
        password: S,
    },
    Ntlm {
        username: S,
        password: S,
        domain: S,
    },
}

impl<S> Auth<S> {
    /// The same auth with `f` applied to every text field, e.g. to expand
    /// `{{variables}}`.
    pub fn map<T>(self, mut f: impl FnMut(S) -> T) -> Auth<T> {
        match self {
            Self::None => Auth::None,
            Self::Basic { user, pass } => Auth::Basic {
                user: f(user),
                pass: f(pass),
            },
            Self::Bearer { token } => Auth::Bearer { token: f(token) },
            Self::ApiKey {
                name,
                value,
                location,
            } => Auth::ApiKey {
                name: f(name),
                value: f(value),
                location,
            },
            Self::Cookie { cookies } => Auth::Cookie {
                cookies: f(cookies),
            },
            Self::Jwt { secret, subject } => Auth::Jwt {
                secret: f(secret),
                subject: f(subject),
            },
            Self::Wsse { username, password } => Auth::Wsse {
                username: f(username),
                password: f(password),
            },
            Self::OAuth2(auth) => Auth::OAuth2(OAuth2Auth {
                grant: auth.grant,
                authorization_url: f(auth.authorization_url),
                access_token_url: f(auth.access_token_url),
                refresh_token_url: f(auth.refresh_token_url),
                client_id: f(auth.client_id),
                client_secret: f(auth.client_secret),
                scope: f(auth.scope),
                username: f(auth.username),
                password: f(auth.password),
                redirect_uri: f(auth.redirect_uri),
                token_id: f(auth.token_id),
                placement: auth.placement,
                token_prefix: f(auth.token_prefix),
                token_param: f(auth.token_param),
                auto_fetch: auth.auto_fetch,
                auto_refresh: auth.auto_refresh,
                token: auth.token,
                extra_params: auth
                    .extra_params
                    .into_iter()
                    .map(|(key, value)| (f(key), f(value)))
                    .collect(),
            }),
            Self::AwsV4(auth) => Auth::AwsV4(AwsV4Auth {
                access_key_id: f(auth.access_key_id),
                secret_access_key: f(auth.secret_access_key),
                session_token: f(auth.session_token),
                region: f(auth.region),
                service: f(auth.service),
                profile_name: f(auth.profile_name),
            }),
            Self::Digest { username, password } => Auth::Digest {
                username: f(username),
                password: f(password),
            },
            Self::Ntlm {
                username,
                password,
                domain,
            } => Auth::Ntlm {
                username: f(username),
                password: f(password),
                domain: f(domain),
            },
        }
    }
}

impl Auth<String> {
    /// The header this auth sends, as `(name, value)`. Auth whose fields are
    /// empty sends none, rather than an empty `Bearer `; Basic auth with only
    /// a password (`curl -u :token`) still sends one. A query API key goes in
    /// the URL instead.
    pub fn header(&self) -> Option<(&str, String)> {
        Some(match self {
            Self::Bearer { token } if !token.is_empty() => {
                ("Authorization", format!("Bearer {token}"))
            }
            Self::Basic { user, pass } if !user.is_empty() || !pass.is_empty() => {
                let encoded = general_purpose::STANDARD.encode(format!("{user}:{pass}"));
                ("Authorization", format!("Basic {encoded}"))
            }
            Self::ApiKey {
                name,
                value,
                location: ApiKeyLocation::Header,
            } if !name.is_empty() && !value.is_empty() => (name.as_str(), value.clone()),
            Self::Cookie { cookies } if !cookies.is_empty() => ("Cookie", cookies.clone()),
            Self::Jwt { secret, subject } if !secret.is_empty() => (
                "Authorization",
                format!("Bearer {}", make_jwt(subject, secret)),
            ),
            Self::Wsse { username, password }
                if crate::wsse::wsse_credentials_present(username, password) =>
            {
                (
                    "X-WSSE",
                    crate::wsse::wsse_header(username, password).expect("credentials checked"),
                )
            }
            Self::OAuth2(auth)
                if auth.placement == TokenPlacement::Header
                    && !auth.token.access_token.is_empty() =>
            {
                let prefix = if auth.token_prefix.is_empty() {
                    "Bearer"
                } else {
                    auth.token_prefix.as_str()
                };
                let value = if prefix.is_empty() {
                    auth.token.access_token.clone()
                } else {
                    format!("{prefix} {}", auth.token.access_token)
                };
                ("Authorization", value)
            }
            _ => return None,
        })
    }
}

impl AuthSettings {
    /// The auth of the active scheme.
    pub fn effective(&self) -> Auth<&str> {
        match self.active {
            AuthKind::None | AuthKind::Inherit => Auth::None,
            AuthKind::Basic => Auth::Basic {
                user: &self.basic.user,
                pass: &self.basic.pass,
            },
            AuthKind::Bearer => Auth::Bearer {
                token: &self.bearer.token,
            },
            AuthKind::ApiKey => Auth::ApiKey {
                name: &self.api_key.name,
                value: &self.api_key.value,
                location: self.api_key.location,
            },
            AuthKind::Cookie => Auth::Cookie {
                cookies: &self.cookie.cookies,
            },
            AuthKind::Jwt => Auth::Jwt {
                secret: &self.jwt.secret,
                subject: &self.jwt.subject,
            },
            AuthKind::Wsse => Auth::Wsse {
                username: &self.wsse.username,
                password: &self.wsse.password,
            },
            AuthKind::OAuth2 => Auth::OAuth2(self.oauth2.borrowed()),
            AuthKind::AwsV4 => Auth::AwsV4(self.aws_v4.borrowed()),
            AuthKind::Digest => Auth::Digest {
                username: &self.digest.username,
                password: &self.digest.password,
            },
            AuthKind::Ntlm => Auth::Ntlm {
                username: &self.ntlm.username,
                password: &self.ntlm.password,
                domain: &self.ntlm.domain,
            },
        }
    }

    /// Whether this auth defers to the nearest folder or the collection.
    pub fn is_inherit(&self) -> bool {
        self.active == AuthKind::Inherit
    }
}

impl OAuth2Settings {
    /// These settings borrowed for resolving and sending.
    pub fn borrowed(&self) -> OAuth2Auth<&str> {
        OAuth2Auth {
            grant: self.grant,
            authorization_url: &self.authorization_url,
            access_token_url: &self.access_token_url,
            refresh_token_url: &self.refresh_token_url,
            client_id: &self.client_id,
            client_secret: &self.client_secret,
            scope: &self.scope,
            username: &self.username,
            password: &self.password,
            redirect_uri: &self.redirect_uri,
            token_id: &self.token_id,
            placement: self.placement,
            token_prefix: &self.token_prefix,
            token_param: &self.token_param,
            auto_fetch: self.auto_fetch,
            auto_refresh: self.auto_refresh,
            token: self.token.clone(),
            extra_params: self
                .extra_params
                .iter()
                .filter(|row| row.enabled && !row.is_blank())
                .map(|row| (row.key.as_str(), row.value.as_str()))
                .collect(),
        }
    }
}

impl AwsV4Settings {
    /// These settings borrowed for resolving and sending.
    pub fn borrowed(&self) -> AwsV4Auth<&str> {
        AwsV4Auth {
            access_key_id: &self.access_key_id,
            secret_access_key: &self.secret_access_key,
            session_token: &self.session_token,
            region: &self.region,
            service: &self.service,
            profile_name: &self.profile_name,
        }
    }
}

/// Where a request's effective auth came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthSource {
    /// The request's own auth (including an explicit No Auth).
    Request,
    /// A folder's auth; the folder's id, nearest first.
    Folder(String),
    /// The collection's auth.
    Collection,
}

/// The auth a request actually sends when it (or its folders) inherit:
/// the request's own auth first, then the nearest folder's, then the
/// collection's; the first one that is not `Inherit` wins, `None`
/// included. `folders` is nearest first.
pub fn resolve_auth<'a>(
    request: &'a AuthSettings,
    folders: &[(&str, &'a AuthSettings)],
    collection: Option<&'a AuthSettings>,
) -> (Auth<&'a str>, AuthSource) {
    let mut candidates: Vec<(&AuthSettings, AuthSource)> = Vec::with_capacity(folders.len() + 2);
    candidates.push((request, AuthSource::Request));
    candidates.extend(
        folders
            .iter()
            .map(|(id, settings)| (*settings, AuthSource::Folder((*id).to_owned()))),
    );
    if let Some(collection) = collection {
        candidates.push((collection, AuthSource::Collection));
    }
    for (settings, source) in &candidates {
        if !settings.is_inherit() {
            return (settings.effective(), source.clone());
        }
    }
    // Every level inherits (or there is no parent auth at all): no auth.
    (Auth::None, AuthSource::Collection)
}

/// [`resolve_auth`] as an owned [`AuthSettings`], for the send path: the
/// winning level's settings, verbatim.
pub fn resolve_auth_settings(
    request: &AuthSettings,
    folders: &[&AuthSettings],
    collection: Option<&AuthSettings>,
) -> AuthSettings {
    let mut candidates: Vec<&AuthSettings> = Vec::with_capacity(folders.len() + 2);
    candidates.push(request);
    candidates.extend_from_slice(folders);
    if let Some(collection) = collection {
        candidates.push(collection);
    }
    for settings in candidates {
        if !settings.is_inherit() {
            return settings.clone();
        }
    }
    AuthSettings::default()
}

impl SavedRequest {
    /// The auth of the active scheme; see [`AuthSettings::effective`].
    pub fn effective_auth(&self) -> Auth<&str> {
        match AuthKind::from(self.auth_type.clone()) {
            AuthKind::None | AuthKind::Inherit => Auth::None,
            AuthKind::Basic => Auth::Basic {
                user: &self.basic_user,
                pass: &self.basic_pass,
            },
            AuthKind::Bearer => Auth::Bearer {
                token: &self.bearer_token,
            },
            AuthKind::ApiKey => Auth::ApiKey {
                name: &self.api_key_name,
                value: &self.api_key_value,
                location: self.api_key_location,
            },
            AuthKind::Cookie => Auth::Cookie {
                cookies: &self.cookie_string,
            },
            AuthKind::Jwt => Auth::Jwt {
                secret: &self.jwt_secret,
                subject: &self.jwt_subject,
            },
            AuthKind::Wsse => Auth::Wsse {
                username: &self.wsse_username,
                password: &self.wsse_password,
            },
            AuthKind::OAuth2 => Auth::OAuth2(OAuth2Auth {
                grant: self.oauth2_grant,
                authorization_url: &self.oauth2_authorization_url,
                access_token_url: &self.oauth2_access_token_url,
                refresh_token_url: &self.oauth2_refresh_token_url,
                client_id: &self.oauth2_client_id,
                client_secret: &self.oauth2_client_secret,
                scope: &self.oauth2_scope,
                username: &self.oauth2_username,
                password: &self.oauth2_password,
                redirect_uri: &self.oauth2_redirect_uri,
                token_id: &self.oauth2_token_id,
                placement: self.oauth2_token_placement,
                token_prefix: &self.oauth2_token_prefix,
                token_param: &self.oauth2_token_param,
                auto_fetch: self.oauth2_auto_fetch,
                auto_refresh: self.oauth2_auto_refresh,
                token: OAuth2Token {
                    access_token: self.oauth2_access_token.clone(),
                    refresh_token: self.oauth2_refresh_token.clone(),
                    expires_at: self.oauth2_expires_at,
                },
                extra_params: self
                    .oauth2_extra_params
                    .iter()
                    .filter(|row| row.enabled && !row.is_blank())
                    .map(|row| (row.key.as_str(), row.value.as_str()))
                    .collect(),
            }),
            AuthKind::AwsV4 => Auth::AwsV4(AwsV4Auth {
                access_key_id: &self.aws_access_key_id,
                secret_access_key: &self.aws_secret_access_key,
                session_token: &self.aws_session_token,
                region: &self.aws_region,
                service: &self.aws_service,
                profile_name: &self.aws_profile_name,
            }),
            AuthKind::Digest => Auth::Digest {
                username: &self.digest_username,
                password: &self.digest_password,
            },
            AuthKind::Ntlm => Auth::Ntlm {
                username: &self.ntlm_username,
                password: &self.ntlm_password,
                domain: &self.ntlm_domain,
            },
        }
    }

    /// The body of the active kind; see [`BodySettings::effective`].
    pub fn effective_body(&self) -> Body<'_> {
        select_body(
            BodyKind::from(self.body_type.clone()),
            &self.body,
            &self.graphql_variables,
            &self.graphql_operation,
            &self.form_data_fields,
        )
    }
}

impl Default for AuthSettings {
    fn default() -> Self {
        Self {
            active: AuthKind::None,
            basic: BasicAuth::default(),
            bearer: BearerAuth::default(),
            api_key: ApiKeyAuth {
                name: String::new(),
                value: String::new(),
                location: ApiKeyLocation::Header,
            },
            cookie: CookieAuth::default(),
            jwt: JwtAuth::default(),
            wsse: WsseAuth::default(),
            oauth2: OAuth2Settings::default(),
            aws_v4: AwsV4Settings::default(),
            digest: DigestAuth::default(),
            ntlm: NtlmAuth::default(),
        }
    }
}

impl super::collection::CollectionAuth {
    /// This collection auth as the request model's settings.
    pub fn to_auth_settings(&self) -> AuthSettings {
        AuthSettings {
            active: self.auth_type.clone().into(),
            basic: BasicAuth {
                user: self.basic_user.clone(),
                pass: self.basic_pass.clone(),
            },
            bearer: BearerAuth {
                token: self.bearer_token.clone(),
            },
            api_key: ApiKeyAuth {
                name: self.api_key_name.clone(),
                value: self.api_key_value.clone(),
                location: self.api_key_location,
            },
            cookie: CookieAuth {
                cookies: self.cookie_string.clone(),
            },
            jwt: JwtAuth {
                secret: self.jwt_secret.clone(),
                subject: self.jwt_subject.clone(),
            },
            wsse: WsseAuth {
                username: self.wsse_username.clone(),
                password: self.wsse_password.clone(),
            },
            oauth2: OAuth2Settings {
                grant: self.oauth2_grant,
                authorization_url: self.oauth2_authorization_url.clone(),
                access_token_url: self.oauth2_access_token_url.clone(),
                refresh_token_url: self.oauth2_refresh_token_url.clone(),
                client_id: self.oauth2_client_id.clone(),
                client_secret: self.oauth2_client_secret.clone(),
                scope: self.oauth2_scope.clone(),
                username: self.oauth2_username.clone(),
                password: self.oauth2_password.clone(),
                redirect_uri: self.oauth2_redirect_uri.clone(),
                token_id: self.oauth2_token_id.clone(),
                placement: self.oauth2_token_placement,
                token_prefix: self.oauth2_token_prefix.clone(),
                token_param: self.oauth2_token_param.clone(),
                auto_fetch: self.oauth2_auto_fetch,
                auto_refresh: self.oauth2_auto_refresh,
                token: OAuth2Token {
                    access_token: self.oauth2_access_token.clone(),
                    refresh_token: self.oauth2_refresh_token.clone(),
                    expires_at: self.oauth2_expires_at,
                },
                extra_params: self.oauth2_extra_params.clone(),
            },
            aws_v4: AwsV4Settings {
                access_key_id: self.aws_access_key_id.clone(),
                secret_access_key: self.aws_secret_access_key.clone(),
                session_token: self.aws_session_token.clone(),
                region: self.aws_region.clone(),
                service: self.aws_service.clone(),
                profile_name: self.aws_profile_name.clone(),
            },
            digest: DigestAuth {
                username: self.digest_username.clone(),
                password: self.digest_password.clone(),
            },
            ntlm: NtlmAuth {
                username: self.ntlm_username.clone(),
                password: self.ntlm_password.clone(),
                domain: self.ntlm_domain.clone(),
            },
        }
    }
}

impl From<BodyType> for BodyKind {
    fn from(kind: BodyType) -> Self {
        match kind {
            BodyType::None => Self::None,
            BodyType::Json => Self::Json,
            BodyType::Xml => Self::Xml,
            BodyType::Text => Self::Text,
            BodyType::FormData => Self::Form,
            BodyType::FormUrlEncoded => Self::FormUrlEncoded,
            BodyType::GraphQL => Self::GraphQl,
        }
    }
}

impl From<BodyKind> for BodyType {
    fn from(kind: BodyKind) -> Self {
        match kind {
            BodyKind::None => Self::None,
            BodyKind::Json => Self::Json,
            BodyKind::Xml => Self::Xml,
            BodyKind::Text => Self::Text,
            BodyKind::Form => Self::FormData,
            BodyKind::FormUrlEncoded => Self::FormUrlEncoded,
            BodyKind::GraphQl => Self::GraphQL,
        }
    }
}

impl From<AuthType> for AuthKind {
    fn from(kind: AuthType) -> Self {
        match kind {
            AuthType::None => Self::None,
            AuthType::Inherit => Self::Inherit,
            AuthType::Basic => Self::Basic,
            AuthType::Bearer => Self::Bearer,
            AuthType::ApiKey => Self::ApiKey,
            AuthType::Cookie => Self::Cookie,
            AuthType::JwtUser => Self::Jwt,
            AuthType::Wsse => Self::Wsse,
            AuthType::OAuth2 => Self::OAuth2,
            AuthType::AwsV4 => Self::AwsV4,
            AuthType::Digest => Self::Digest,
            AuthType::Ntlm => Self::Ntlm,
        }
    }
}

impl From<AuthKind> for AuthType {
    fn from(kind: AuthKind) -> Self {
        match kind {
            AuthKind::None => Self::None,
            AuthKind::Inherit => Self::Inherit,
            AuthKind::Basic => Self::Basic,
            AuthKind::Bearer => Self::Bearer,
            AuthKind::ApiKey => Self::ApiKey,
            AuthKind::Cookie => Self::Cookie,
            AuthKind::Jwt => Self::JwtUser,
            AuthKind::Wsse => Self::Wsse,
            AuthKind::OAuth2 => Self::OAuth2,
            AuthKind::AwsV4 => Self::AwsV4,
            AuthKind::Digest => Self::Digest,
            AuthKind::Ntlm => Self::Ntlm,
        }
    }
}

impl From<SavedRequest> for Request {
    fn from(r: SavedRequest) -> Self {
        Self {
            id: r.id.into(),
            collection_id: r.collection_id.into(),
            group_id: r.group_id.map(Into::into),
            sort_order: r.sort_order,
            name: r.name,
            method: r.method,
            url: r.url,
            params: r.params,
            headers: r.headers,
            body: BodySettings {
                kind: r.body_type.into(),
                text: r.body,
                graphql_variables: r.graphql_variables,
                graphql_operation: r.graphql_operation,
                form: r.form_data_fields,
            },
            auth: AuthSettings {
                active: r.auth_type.into(),
                basic: BasicAuth {
                    user: r.basic_user,
                    pass: r.basic_pass,
                },
                bearer: BearerAuth {
                    token: r.bearer_token,
                },
                api_key: ApiKeyAuth {
                    name: r.api_key_name,
                    value: r.api_key_value,
                    location: r.api_key_location,
                },
                cookie: CookieAuth {
                    cookies: r.cookie_string,
                },
                jwt: JwtAuth {
                    secret: r.jwt_secret,
                    subject: r.jwt_subject,
                },
                wsse: WsseAuth {
                    username: r.wsse_username,
                    password: r.wsse_password,
                },
                oauth2: OAuth2Settings {
                    grant: r.oauth2_grant,
                    authorization_url: r.oauth2_authorization_url,
                    access_token_url: r.oauth2_access_token_url,
                    refresh_token_url: r.oauth2_refresh_token_url,
                    client_id: r.oauth2_client_id,
                    client_secret: r.oauth2_client_secret,
                    scope: r.oauth2_scope,
                    username: r.oauth2_username,
                    password: r.oauth2_password,
                    redirect_uri: r.oauth2_redirect_uri,
                    token_id: r.oauth2_token_id,
                    placement: r.oauth2_token_placement,
                    token_prefix: r.oauth2_token_prefix,
                    token_param: r.oauth2_token_param,
                    auto_fetch: r.oauth2_auto_fetch,
                    auto_refresh: r.oauth2_auto_refresh,
                    token: OAuth2Token {
                        access_token: r.oauth2_access_token,
                        refresh_token: r.oauth2_refresh_token,
                        expires_at: r.oauth2_expires_at,
                    },
                    extra_params: r.oauth2_extra_params,
                },
                aws_v4: AwsV4Settings {
                    access_key_id: r.aws_access_key_id,
                    secret_access_key: r.aws_secret_access_key,
                    session_token: r.aws_session_token,
                    region: r.aws_region,
                    service: r.aws_service,
                    profile_name: r.aws_profile_name,
                },
                digest: DigestAuth {
                    username: r.digest_username,
                    password: r.digest_password,
                },
                ntlm: NtlmAuth {
                    username: r.ntlm_username,
                    password: r.ntlm_password,
                    domain: r.ntlm_domain,
                },
            },
            script_cookies: r.cookies,
            scripts: Scripts {
                pre_request: r.pre_request_script,
                post_response: r.post_response_script,
                test: r.test_script,
            },
            timeout_ms: r.timeout_ms,
            follow_redirects: r.follow_redirects,
            max_redirects: r.max_redirects,
            encode_url: r.encode_url,
            accept_invalid_certs: r.accept_invalid_certs,
            request_vars: r.request_vars,
            tags: r.tags,
        }
    }
}

impl From<Request> for SavedRequest {
    fn from(r: Request) -> Self {
        let AuthSettings {
            active,
            basic,
            bearer,
            api_key,
            cookie,
            jwt,
            wsse,
            oauth2,
            aws_v4,
            digest,
            ntlm,
        } = r.auth;
        Self {
            id: r.id.into(),
            collection_id: r.collection_id.into(),
            group_id: r.group_id.map(Into::into),
            sort_order: r.sort_order,
            name: r.name,
            description: String::new(),
            method: r.method,
            url: r.url,
            headers: r.headers,
            params: r.params,
            body: r.body.text,
            body_type: r.body.kind.into(),
            graphql_variables: r.body.graphql_variables,
            graphql_operation: r.body.graphql_operation,
            auth_type: active.into(),
            bearer_token: bearer.token,
            basic_user: basic.user,
            basic_pass: basic.pass,
            api_key_name: api_key.name,
            api_key_value: api_key.value,
            api_key_location: api_key.location,
            form_data_fields: r.body.form,
            cookie_string: cookie.cookies,
            cookies: r.script_cookies,
            jwt_secret: jwt.secret,
            jwt_subject: jwt.subject,
            jwt_algo: JWT_ALGO.to_owned(),
            wsse_username: wsse.username,
            wsse_password: wsse.password,
            oauth2_grant: oauth2.grant,
            oauth2_authorization_url: oauth2.authorization_url,
            oauth2_access_token_url: oauth2.access_token_url,
            oauth2_refresh_token_url: oauth2.refresh_token_url,
            oauth2_client_id: oauth2.client_id,
            oauth2_client_secret: oauth2.client_secret,
            oauth2_scope: oauth2.scope,
            oauth2_username: oauth2.username,
            oauth2_password: oauth2.password,
            oauth2_redirect_uri: oauth2.redirect_uri,
            oauth2_token_id: oauth2.token_id,
            oauth2_token_placement: oauth2.placement,
            oauth2_token_prefix: oauth2.token_prefix,
            oauth2_token_param: oauth2.token_param,
            oauth2_auto_fetch: oauth2.auto_fetch,
            oauth2_auto_refresh: oauth2.auto_refresh,
            oauth2_access_token: oauth2.token.access_token,
            oauth2_refresh_token: oauth2.token.refresh_token,
            oauth2_expires_at: oauth2.token.expires_at,
            oauth2_extra_params: oauth2.extra_params,
            aws_access_key_id: aws_v4.access_key_id,
            aws_secret_access_key: aws_v4.secret_access_key,
            aws_session_token: aws_v4.session_token,
            aws_region: aws_v4.region,
            aws_service: aws_v4.service,
            aws_profile_name: aws_v4.profile_name,
            digest_username: digest.username,
            digest_password: digest.password,
            ntlm_username: ntlm.username,
            ntlm_password: ntlm.password,
            ntlm_domain: ntlm.domain,
            pre_request_script: r.scripts.pre_request,
            post_response_script: r.scripts.post_response,
            test_script: r.scripts.test,
            timeout_ms: r.timeout_ms,
            follow_redirects: r.follow_redirects,
            max_redirects: r.max_redirects,
            encode_url: r.encode_url,
            accept_invalid_certs: r.accept_invalid_certs,
            request_vars: r.request_vars,
            tags: r.tags,
            examples: Vec::new(),
        }
    }
}

/// [`SavedRequest`]'s serialized shape over borrowed data, so writing a
/// request copies nothing. Field names and order must match it exactly; the
/// golden tests hold them to it.
#[derive(Serialize)]
struct SavedRequestRef<'a> {
    id: &'a RequestId,
    collection_id: &'a CollectionId,
    group_id: &'a Option<GroupId>,
    sort_order: i64,
    name: &'a str,
    #[serde(skip_serializing_if = "is_empty_str")]
    description: &'a str,
    method: &'a HttpMethod,
    url: &'a str,
    headers: &'a [KeyValue],
    params: &'a [KeyValue],
    body: &'a str,
    body_type: BodyType,
    graphql_variables: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    graphql_operation: &'a str,
    auth_type: AuthType,
    bearer_token: &'a str,
    basic_user: &'a str,
    basic_pass: &'a str,
    api_key_name: &'a str,
    api_key_value: &'a str,
    api_key_location: &'a ApiKeyLocation,
    form_data_fields: &'a [FormField],
    cookie_string: &'a str,
    cookies: &'a [KeyValue],
    jwt_secret: &'a str,
    jwt_subject: &'a str,
    jwt_algo: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    wsse_username: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    wsse_password: &'a str,
    #[serde(default, skip_serializing_if = "is_default_grant")]
    oauth2_grant: OAuth2Grant,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    oauth2_authorization_url: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    oauth2_access_token_url: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    oauth2_refresh_token_url: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    oauth2_client_id: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    oauth2_client_secret: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    oauth2_scope: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    oauth2_username: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    oauth2_password: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    oauth2_redirect_uri: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    oauth2_token_id: &'a str,
    #[serde(default, skip_serializing_if = "is_default_placement")]
    oauth2_token_placement: TokenPlacement,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    oauth2_token_prefix: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    oauth2_token_param: &'a str,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    oauth2_auto_fetch: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    oauth2_auto_refresh: bool,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    oauth2_access_token: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    oauth2_refresh_token: &'a str,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    oauth2_expires_at: i64,
    #[serde(default, skip_serializing_if = "<[_]>::is_empty")]
    oauth2_extra_params: &'a [KeyValue],
    #[serde(default, skip_serializing_if = "is_empty_str")]
    aws_access_key_id: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    aws_secret_access_key: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    aws_session_token: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    aws_region: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    aws_service: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    aws_profile_name: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    digest_username: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    digest_password: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    ntlm_username: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    ntlm_password: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    ntlm_domain: &'a str,
    pre_request_script: &'a str,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    post_response_script: &'a str,
    test_script: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    timeout_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    follow_redirects: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_redirects: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    encode_url: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    accept_invalid_certs: Option<bool>,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    request_vars: &'a [crate::domain::environment::EnvVariable],
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    tags: &'a [String],
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    examples: &'a [super::collection::ResponseExample],
}

fn is_empty_str(s: &&str) -> bool {
    s.is_empty()
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_default_grant(grant: &OAuth2Grant) -> bool {
    *grant == OAuth2Grant::default()
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_default_placement(placement: &TokenPlacement) -> bool {
    *placement == TokenPlacement::default()
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero_i64(value: &i64) -> bool {
    *value == 0
}

impl Serialize for Request {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (auth, body) = (&self.auth, &self.body);
        SavedRequestRef {
            id: &self.id,
            collection_id: &self.collection_id,
            group_id: &self.group_id,
            sort_order: self.sort_order,
            name: &self.name,
            description: "",
            method: &self.method,
            url: &self.url,
            headers: &self.headers,
            params: &self.params,
            body: &body.text,
            body_type: body.kind.into(),
            graphql_variables: &body.graphql_variables,
            graphql_operation: &body.graphql_operation,
            auth_type: auth.active.into(),
            bearer_token: &auth.bearer.token,
            basic_user: &auth.basic.user,
            basic_pass: &auth.basic.pass,
            api_key_name: &auth.api_key.name,
            api_key_value: &auth.api_key.value,
            api_key_location: &auth.api_key.location,
            form_data_fields: &body.form,
            cookie_string: &auth.cookie.cookies,
            cookies: &self.script_cookies,
            jwt_secret: &auth.jwt.secret,
            jwt_subject: &auth.jwt.subject,
            jwt_algo: JWT_ALGO,
            wsse_username: &auth.wsse.username,
            wsse_password: &auth.wsse.password,
            oauth2_grant: auth.oauth2.grant,
            oauth2_authorization_url: &auth.oauth2.authorization_url,
            oauth2_access_token_url: &auth.oauth2.access_token_url,
            oauth2_refresh_token_url: &auth.oauth2.refresh_token_url,
            oauth2_client_id: &auth.oauth2.client_id,
            oauth2_client_secret: &auth.oauth2.client_secret,
            oauth2_scope: &auth.oauth2.scope,
            oauth2_username: &auth.oauth2.username,
            oauth2_password: &auth.oauth2.password,
            oauth2_redirect_uri: &auth.oauth2.redirect_uri,
            oauth2_token_id: &auth.oauth2.token_id,
            oauth2_token_placement: auth.oauth2.placement,
            oauth2_token_prefix: &auth.oauth2.token_prefix,
            oauth2_token_param: &auth.oauth2.token_param,
            oauth2_auto_fetch: auth.oauth2.auto_fetch,
            oauth2_auto_refresh: auth.oauth2.auto_refresh,
            oauth2_access_token: &auth.oauth2.token.access_token,
            oauth2_refresh_token: &auth.oauth2.token.refresh_token,
            oauth2_expires_at: auth.oauth2.token.expires_at,
            oauth2_extra_params: &auth.oauth2.extra_params,
            aws_access_key_id: &auth.aws_v4.access_key_id,
            aws_secret_access_key: &auth.aws_v4.secret_access_key,
            aws_session_token: &auth.aws_v4.session_token,
            aws_region: &auth.aws_v4.region,
            aws_service: &auth.aws_v4.service,
            aws_profile_name: &auth.aws_v4.profile_name,
            digest_username: &auth.digest.username,
            digest_password: &auth.digest.password,
            ntlm_username: &auth.ntlm.username,
            ntlm_password: &auth.ntlm.password,
            ntlm_domain: &auth.ntlm.domain,
            pre_request_script: &self.scripts.pre_request,
            post_response_script: &self.scripts.post_response,
            test_script: &self.scripts.test,
            timeout_ms: self.timeout_ms,
            follow_redirects: self.follow_redirects,
            max_redirects: self.max_redirects,
            encode_url: self.encode_url,
            accept_invalid_certs: self.accept_invalid_certs,
            request_vars: &self.request_vars,
            tags: &self.tags,
            examples: &[],
        }
        .serialize(serializer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn every_scheme_filled() -> AuthSettings {
        AuthSettings {
            active: AuthKind::None,
            basic: BasicAuth {
                user: "u".into(),
                pass: "p".into(),
            },
            bearer: BearerAuth { token: "t".into() },
            api_key: ApiKeyAuth {
                name: "k".into(),
                value: "v".into(),
                location: ApiKeyLocation::Query,
            },
            cookie: CookieAuth {
                cookies: "c=1".into(),
            },
            jwt: JwtAuth {
                secret: "s".into(),
                subject: "sub".into(),
            },
            wsse: WsseAuth {
                username: "wu".into(),
                password: "wp".into(),
            },
            oauth2: OAuth2Settings {
                grant: OAuth2Grant::Password,
                authorization_url: "https://x/authorize".into(),
                access_token_url: "https://x/token".into(),
                refresh_token_url: "https://x/refresh".into(),
                client_id: "cid".into(),
                client_secret: "csecret".into(),
                scope: "read".into(),
                username: "ou".into(),
                password: "op".into(),
                redirect_uri: "https://x/cb".into(),
                token_id: "tok".into(),
                placement: TokenPlacement::Url,
                token_prefix: "Token".into(),
                token_param: "token".into(),
                auto_fetch: true,
                auto_refresh: true,
                token: OAuth2Token {
                    access_token: "at".into(),
                    refresh_token: "rt".into(),
                    expires_at: 42,
                },
                extra_params: Vec::new(),
            },
            aws_v4: AwsV4Settings {
                access_key_id: "AKIA".into(),
                secret_access_key: "aws-secret".into(),
                session_token: "aws-session".into(),
                region: "us-east-1".into(),
                service: "s3".into(),
                profile_name: "dev".into(),
            },
            digest: DigestAuth {
                username: "du".into(),
                password: "dp".into(),
            },
            ntlm: NtlmAuth {
                username: "nu".into(),
                password: "np".into(),
                domain: "DOM".into(),
            },
        }
    }

    #[test]
    fn effective_auth_is_exactly_the_active_scheme() {
        let mut auth = every_scheme_filled();
        let cases = [
            (AuthKind::None, Auth::None),
            (
                AuthKind::Basic,
                Auth::Basic {
                    user: "u",
                    pass: "p",
                },
            ),
            (AuthKind::Bearer, Auth::Bearer { token: "t" }),
            (
                AuthKind::ApiKey,
                Auth::ApiKey {
                    name: "k",
                    value: "v",
                    location: ApiKeyLocation::Query,
                },
            ),
            (AuthKind::Cookie, Auth::Cookie { cookies: "c=1" }),
            (
                AuthKind::Jwt,
                Auth::Jwt {
                    secret: "s",
                    subject: "sub",
                },
            ),
            (
                AuthKind::Wsse,
                Auth::Wsse {
                    username: "wu",
                    password: "wp",
                },
            ),
            (
                AuthKind::OAuth2,
                Auth::OAuth2({
                    let mut oauth = oauth2_auth::<&str>();
                    oauth.placement = TokenPlacement::Url;
                    oauth.token_prefix = "Token";
                    oauth.token_param = "token";
                    oauth
                }),
            ),
            (
                AuthKind::AwsV4,
                Auth::AwsV4(AwsV4Auth {
                    access_key_id: "AKIA",
                    secret_access_key: "aws-secret",
                    session_token: "aws-session",
                    region: "us-east-1",
                    service: "s3",
                    profile_name: "dev",
                }),
            ),
            (
                AuthKind::Digest,
                Auth::Digest {
                    username: "du",
                    password: "dp",
                },
            ),
            (
                AuthKind::Ntlm,
                Auth::Ntlm {
                    username: "nu",
                    password: "np",
                    domain: "DOM",
                },
            ),
        ];
        for (kind, expected) in cases {
            auth.active = kind;
            assert_eq!(auth.effective(), expected, "{kind:?}");
        }
    }

    fn oauth2_auth<S: From<&'static str>>() -> OAuth2Auth<S> {
        OAuth2Auth {
            grant: OAuth2Grant::Password,
            authorization_url: "https://x/authorize".into(),
            access_token_url: "https://x/token".into(),
            refresh_token_url: "https://x/refresh".into(),
            client_id: "cid".into(),
            client_secret: "csecret".into(),
            scope: "read".into(),
            username: "ou".into(),
            password: "op".into(),
            redirect_uri: "https://x/cb".into(),
            token_id: "tok".into(),
            placement: TokenPlacement::Header,
            token_prefix: "".into(),
            token_param: "".into(),
            auto_fetch: true,
            auto_refresh: true,
            token: OAuth2Token {
                access_token: "at".into(),
                refresh_token: "rt".into(),
                expires_at: 42,
            },
            extra_params: Vec::new(),
        }
    }

    #[test]
    fn oauth2_header_uses_the_prefix_and_url_placement_sends_none() {
        let mut auth: OAuth2Auth<String> = oauth2_auth();
        assert_eq!(
            Auth::OAuth2(auth.clone()).header(),
            Some(("Authorization", "Bearer at".to_owned()))
        );
        auth.token_prefix = "Token".into();
        assert_eq!(
            Auth::OAuth2(auth.clone()).header(),
            Some(("Authorization", "Token at".to_owned()))
        );
        auth.placement = TokenPlacement::Url;
        assert_eq!(Auth::OAuth2(auth.clone()).header(), None);
        auth.placement = TokenPlacement::Header;
        auth.token.access_token.clear();
        assert_eq!(Auth::OAuth2(auth).header(), None);

        let aws = Auth::AwsV4(AwsV4Auth {
            access_key_id: "AKIA".into(),
            secret_access_key: "secret".into(),
            session_token: String::new(),
            region: "us-east-1".into(),
            service: "s3".into(),
            profile_name: String::new(),
        });
        assert_eq!(aws.header(), None);
    }

    #[test]
    fn basic_auth_with_only_a_password_sends_its_header() {
        let basic = |user: &str, pass: &str| {
            Auth::Basic {
                user: user.to_owned(),
                pass: pass.to_owned(),
            }
            .header()
            .map(|(name, value)| (name.to_owned(), value))
        };
        assert_eq!(
            basic("", "PAT"),
            Some(("Authorization".to_owned(), "Basic OlBBVA==".to_owned()))
        );
        assert_eq!(
            basic("bob", ""),
            Some(("Authorization".to_owned(), "Basic Ym9iOg==".to_owned()))
        );
        assert_eq!(basic("", ""), None);
    }

    #[test]
    fn effective_body_is_exactly_the_active_kind() {
        let mut body = BodySettings {
            kind: BodyKind::None,
            text: "{\"a\":1}".into(),
            graphql_variables: "{}".into(),
            graphql_operation: "GetThing".into(),
            form: Vec::new(),
        };
        assert_eq!(body.effective(), Body::None, "text is present but not sent");
        body.kind = BodyKind::Json;
        assert_eq!(body.effective(), Body::Json("{\"a\":1}"));
        body.kind = BodyKind::GraphQl;
        assert_eq!(
            body.effective(),
            Body::GraphQl {
                query: "{\"a\":1}",
                variables: "{}",
                operation: "GetThing"
            }
        );
        body.kind = BodyKind::Xml;
        assert_eq!(body.effective(), Body::Xml("{\"a\":1}"));
        body.kind = BodyKind::Form;
        assert_eq!(body.effective(), Body::Form(&[]));
        body.kind = BodyKind::FormUrlEncoded;
        assert_eq!(body.effective(), Body::FormUrlEncoded(&[]));
    }

    fn bearer(token: &str) -> AuthSettings {
        AuthSettings {
            active: AuthKind::Bearer,
            bearer: BearerAuth {
                token: token.into(),
            },
            ..AuthSettings::default()
        }
    }

    fn inheriting() -> AuthSettings {
        AuthSettings {
            active: AuthKind::Inherit,
            ..AuthSettings::default()
        }
    }

    #[test]
    fn resolve_auth_walks_request_folder_then_collection() {
        let request = inheriting();
        let inner = inheriting();
        let outer = bearer("folder");
        let collection = bearer("collection");
        let folders = [("inner", &inner), ("outer", &outer)];

        let (auth, source) = resolve_auth(&request, &folders, Some(&collection));
        assert_eq!(auth, Auth::Bearer { token: "folder" });
        assert_eq!(source, AuthSource::Folder("outer".into()));

        let request = bearer("own");
        let (auth, source) = resolve_auth(&request, &folders, Some(&collection));
        assert_eq!(auth, Auth::Bearer { token: "own" });
        assert_eq!(source, AuthSource::Request);

        let none_request = inheriting();
        let (auth, source) = resolve_auth(&none_request, &[], Some(&collection));
        assert_eq!(
            auth,
            Auth::Bearer {
                token: "collection"
            }
        );
        assert_eq!(source, AuthSource::Collection);

        let none_request = inheriting();
        let (auth, _) = resolve_auth(&none_request, &[], None);
        assert_eq!(auth, Auth::None);
    }

    #[test]
    fn resolve_auth_settings_clones_the_winner() {
        let request = inheriting();
        let collection = bearer("collection");
        let resolved = resolve_auth_settings(&request, &[], Some(&collection));
        assert_eq!(resolved.active, AuthKind::Bearer);
        assert_eq!(resolved.bearer.token, "collection");
        assert_eq!(
            resolve_auth_settings(&inheriting(), &[], None),
            AuthSettings::default()
        );
    }

    #[test]
    fn wsse_auth_sends_an_x_wsse_header() {
        let auth = Auth::Wsse {
            username: "u".into(),
            password: "p".into(),
        };
        let header = auth.header().expect("WSSE header");
        assert_eq!(header.0, "X-WSSE");
        assert!(
            header
                .1
                .starts_with("UsernameToken Username=\"u\", PasswordDigest=\""),
            "{}",
            header.1
        );
        let empty = Auth::Wsse {
            username: String::new(),
            password: "p".into(),
        };
        assert_eq!(empty.header(), None);
    }

    #[test]
    fn kinds_map_to_the_legacy_enums_and_back() {
        for kind in [
            AuthKind::None,
            AuthKind::Inherit,
            AuthKind::Basic,
            AuthKind::Bearer,
            AuthKind::ApiKey,
            AuthKind::Cookie,
            AuthKind::Jwt,
            AuthKind::Wsse,
            AuthKind::OAuth2,
            AuthKind::AwsV4,
        ] {
            assert_eq!(AuthKind::from(AuthType::from(kind)), kind);
        }
        for kind in [
            BodyKind::None,
            BodyKind::Json,
            BodyKind::Xml,
            BodyKind::Text,
            BodyKind::Form,
            BodyKind::FormUrlEncoded,
            BodyKind::GraphQl,
        ] {
            assert_eq!(BodyKind::from(BodyType::from(kind)), kind);
        }
    }
}
