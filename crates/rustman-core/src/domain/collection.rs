use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use super::environment::EnvVariable;
use super::proxy::{ProxyEndpoint, ResolvedProxy};
use super::request::{
    ApiKeyLocation, AuthType, BodyType, FormField, HttpMethod, KeyValue, OAuth2Grant,
    TokenPlacement,
};

fn default_jwt_algo() -> String {
    "HS256".to_owned()
}

/// A named top-level container of requests and groups.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Collection {
    pub id: String,
    pub name: String,
    /// What the collection is for; shown in the docs generator.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Milliseconds since the Unix epoch.
    pub created_at: i64,
    /// Where the collection was imported from, for collections that can be
    /// fetched again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<CollectionSource>,
    /// Variables that apply to every request in the collection.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variables: Vec<EnvVariable>,
    /// Collection-page settings (headers, auth, scripts, presets, proxy, …).
    /// `None` means defaults; kept additive so existing files don't change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<Box<CollectionSettings>>,
    /// Tags that apply to every request in the collection (inherited by
    /// folders and requests, for the collection runner's tag filters).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

/// Everything configured on a collection's settings page.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CollectionSettings {
    /// Headers sent with every request in the collection.
    pub headers: Vec<KeyValue>,
    /// Post-response variables (expr evaluated after a response in Bruno).
    pub response_vars: Vec<EnvVariable>,
    pub auth: CollectionAuth,
    pub scripts: CollectionScripts,
    /// Collection-level tests, run after each response.
    pub tests: String,
    pub protobuf: ProtobufSettings,
    pub presets: CollectionPresets,
    pub proxy: CollectionProxy,
    pub client_certificates: Vec<ClientCertificate>,
    /// Per-collection TLS override; `None` inherits the app/CLI setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accept_invalid_certs: Option<bool>,
    pub request_settings: CollectionRequestSettings,
    /// Optional `.env` file loaded at send time as the lowest-precedence
    /// variable layer. Relative paths resolve against the collection file's
    /// directory or the app's data directory.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub env_file: String,
    /// Order in which collection, folder and request scripts run.
    #[serde(default, skip_serializing_if = "is_default_script_flow")]
    pub script_flow: ScriptFlow,
}

/// How collection, folder and request scripts are ordered around a request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScriptFlow {
    /// Collection/folder/request pre scripts; request/folder/collection post
    /// scripts; then request/folder/collection tests.
    #[default]
    Sandwich,
    /// Collection/folder/request order for each phase separately.
    Sequential,
}

impl ScriptFlow {
    pub const ALL: [Self; 2] = [Self::Sandwich, Self::Sequential];

    pub fn label(self) -> &'static str {
        match self {
            Self::Sandwich => "Sandwich",
            Self::Sequential => "Sequential",
        }
    }

    /// The value stored in OpenCollection's `extensions.bruno.scripts.flow`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sandwich => "sandwich",
            Self::Sequential => "sequential",
        }
    }
}

impl std::fmt::Display for ScriptFlow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

impl std::str::FromStr for ScriptFlow {
    type Err = ();

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "sandwich" => Ok(Self::Sandwich),
            "sequential" => Ok(Self::Sequential),
            _ => Err(()),
        }
    }
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_default_script_flow(flow: &ScriptFlow) -> bool {
    *flow == ScriptFlow::default()
}

/// Adds the enabled headers from `collection` that `headers` doesn't already
/// set, case-insensitively. A request's own enabled header wins over the
/// collection's.
pub fn merge_collection_headers(headers: &mut Vec<KeyValue>, collection: &[KeyValue]) {
    for header in collection {
        let key = header.key.trim();
        let already_sent = headers
            .iter()
            .any(|h| h.enabled && h.key.eq_ignore_ascii_case(key));
        if !header.enabled || key.is_empty() || already_sent {
            continue;
        }
        headers.push(KeyValue {
            id: uuid::Uuid::new_v4().to_string(),
            key: key.to_owned(),
            value: header.value.clone(),
            enabled: true,
        });
    }
}

impl CollectionSettings {
    /// TLS certificate policy for a request: the request's own choice wins,
    /// then the collection's; `None` leaves the app/CLI default in place.
    pub fn resolve_accept_invalid_certs(&self, request: Option<bool>) -> Option<bool> {
        request.or(self.accept_invalid_certs)
    }

    /// Whether nothing has been configured, so the field can be omitted.
    pub fn is_empty(&self) -> bool {
        self.headers
            .iter()
            .all(|h| h.key.is_empty() && h.value.is_empty())
            && self.response_vars.is_empty()
            && self.auth == CollectionAuth::default()
            && self.scripts == CollectionScripts::default()
            && self.tests.trim().is_empty()
            && self.protobuf == ProtobufSettings::default()
            && self.presets == CollectionPresets::default()
            && self.proxy == CollectionProxy::default()
            && self.client_certificates.is_empty()
            && self.accept_invalid_certs.is_none()
            && self.request_settings == CollectionRequestSettings::default()
            && self.env_file.trim().is_empty()
            && self.script_flow == ScriptFlow::default()
    }
}

/// Auth applied to requests that choose "Inherit from collection".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CollectionAuth {
    pub auth_type: AuthType,
    pub bearer_token: String,
    pub basic_user: String,
    pub basic_pass: String,
    pub api_key_name: String,
    pub api_key_value: String,
    pub api_key_location: ApiKeyLocation,
    pub cookie_string: String,
    pub jwt_secret: String,
    pub jwt_subject: String,
    pub jwt_algo: String,
    #[serde(default)]
    pub wsse_username: String,
    #[serde(default)]
    pub wsse_password: String,
    #[serde(default, skip_serializing_if = "is_default_grant")]
    pub oauth2_grant: OAuth2Grant,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_authorization_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_access_token_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_refresh_token_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_client_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_client_secret: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_scope: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_username: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_password: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_redirect_uri: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_token_id: String,
    #[serde(default, skip_serializing_if = "is_default_placement")]
    pub oauth2_token_placement: TokenPlacement,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_token_prefix: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_token_param: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub oauth2_auto_fetch: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub oauth2_auto_refresh: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_access_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_refresh_token: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub oauth2_expires_at: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub oauth2_extra_params: Vec<KeyValue>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub aws_access_key_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub aws_secret_access_key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub aws_session_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub aws_region: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub aws_service: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub aws_profile_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub digest_username: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub digest_password: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ntlm_username: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ntlm_password: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ntlm_domain: String,
}

impl Default for CollectionAuth {
    fn default() -> Self {
        Self {
            auth_type: AuthType::None,
            bearer_token: String::new(),
            basic_user: String::new(),
            basic_pass: String::new(),
            api_key_name: String::new(),
            api_key_value: String::new(),
            api_key_location: ApiKeyLocation::Header,
            cookie_string: String::new(),
            jwt_secret: String::new(),
            jwt_subject: String::new(),
            jwt_algo: default_jwt_algo(),
            wsse_username: String::new(),
            wsse_password: String::new(),
            oauth2_grant: OAuth2Grant::default(),
            oauth2_authorization_url: String::new(),
            oauth2_access_token_url: String::new(),
            oauth2_refresh_token_url: String::new(),
            oauth2_client_id: String::new(),
            oauth2_client_secret: String::new(),
            oauth2_scope: String::new(),
            oauth2_username: String::new(),
            oauth2_password: String::new(),
            oauth2_redirect_uri: String::new(),
            oauth2_token_id: String::new(),
            oauth2_token_placement: TokenPlacement::default(),
            oauth2_token_prefix: String::new(),
            oauth2_token_param: String::new(),
            oauth2_auto_fetch: false,
            oauth2_auto_refresh: false,
            oauth2_access_token: String::new(),
            oauth2_refresh_token: String::new(),
            oauth2_expires_at: 0,
            oauth2_extra_params: Vec::new(),
            aws_access_key_id: String::new(),
            aws_secret_access_key: String::new(),
            aws_session_token: String::new(),
            aws_region: String::new(),
            aws_service: String::new(),
            aws_profile_name: String::new(),
            digest_username: String::new(),
            digest_password: String::new(),
            ntlm_username: String::new(),
            ntlm_password: String::new(),
            ntlm_domain: String::new(),
        }
    }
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

impl CollectionAuth {
    /// Whether a scheme other than No Auth is selected.
    pub fn is_configured(&self) -> bool {
        self.auth_type != AuthType::None
    }
}

/// Collection-level scripts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CollectionScripts {
    /// Pre Request script.
    pub pre_request: String,
    /// Post Response script.
    pub post_response: String,
}

/// Proto files and import paths for gRPC.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProtobufSettings {
    pub proto_files: Vec<String>,
    pub import_paths: Vec<ProtobufImportPath>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProtobufImportPath {
    pub path: String,
    pub enabled: bool,
}

/// Defaults for new requests in the collection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CollectionPresets {
    pub request_type: PresetRequestType,
    pub request_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_environment: Option<String>,
}

impl Default for CollectionPresets {
    fn default() -> Self {
        Self {
            request_type: PresetRequestType::Http,
            request_url: String::new(),
            default_environment: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PresetRequestType {
    #[default]
    Http,
    Graphql,
    Grpc,
    Websocket,
}

impl std::fmt::Display for PresetRequestType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

impl PresetRequestType {
    pub const ALL: [Self; 4] = [Self::Http, Self::Graphql, Self::Grpc, Self::Websocket];

    pub fn label(self) -> &'static str {
        match self {
            Self::Http => "HTTP",
            Self::Graphql => "GraphQL",
            Self::Grpc => "gRPC",
            Self::Websocket => "WebSocket",
        }
    }
}

/// Per-collection proxy override.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CollectionProxy {
    pub mode: ProxyMode,
    pub protocol: String,
    pub hostname: String,
    pub port: String,
    pub username: String,
    pub password: String,
    pub auth_enabled: bool,
    pub bypass_proxy: String,
}

impl Default for CollectionProxy {
    fn default() -> Self {
        Self {
            mode: ProxyMode::Inherit,
            protocol: "http".to_owned(),
            hostname: String::new(),
            port: String::new(),
            username: String::new(),
            password: String::new(),
            auth_enabled: false,
            bypass_proxy: String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProxyMode {
    #[default]
    Inherit,
    Custom,
    Off,
}

impl CollectionProxy {
    /// This collection's proxy, with `Inherit` taking the app-wide one.
    pub fn resolve(&self, inherited: &ResolvedProxy) -> ResolvedProxy {
        match self.mode {
            ProxyMode::Inherit => inherited.clone(),
            ProxyMode::Off => ResolvedProxy::Off,
            ProxyMode::Custom => ResolvedProxy::Custom(ProxyEndpoint {
                protocol: self.protocol.clone(),
                hostname: self.hostname.clone(),
                port: self.port.clone(),
                username: self.username.clone(),
                password: self.password.clone(),
                auth_enabled: self.auth_enabled,
                bypass_proxy: self.bypass_proxy.clone(),
            }),
        }
    }
}

impl std::fmt::Display for ProxyMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

impl ProxyMode {
    pub const ALL: [Self; 3] = [Self::Inherit, Self::Custom, Self::Off];

    pub fn label(self) -> &'static str {
        match self {
            Self::Inherit => "Inherit",
            Self::Custom => "Custom",
            Self::Off => "Off",
        }
    }
}

/// One client certificate entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientCertificate {
    pub domain: String,
    pub cert_type: ClientCertificateType,
    pub cert_file_path: String,
    pub key_file_path: String,
    pub pfx_file_path: String,
    pub passphrase: String,
    pub disabled: bool,
}

impl Default for ClientCertificate {
    fn default() -> Self {
        Self {
            domain: String::new(),
            cert_type: ClientCertificateType::Cert,
            cert_file_path: String::new(),
            key_file_path: String::new(),
            pfx_file_path: String::new(),
            passphrase: String::new(),
            disabled: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClientCertificateType {
    #[default]
    Cert,
    Pfx,
}

impl std::fmt::Display for ClientCertificateType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

impl ClientCertificateType {
    pub const ALL: [Self; 2] = [Self::Cert, Self::Pfx];

    pub fn label(self) -> &'static str {
        match self {
            Self::Cert => "Cert & Key",
            Self::Pfx => "PFX",
        }
    }
}

/// HTTP/GraphQL protocol version overrides.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CollectionRequestSettings {
    pub http_version: HttpVersionMode,
    pub graphql_version: HttpVersionMode,
}

impl CollectionRequestSettings {
    pub fn is_configured(&self) -> bool {
        self.http_version != HttpVersionMode::Inherit
            || self.graphql_version != HttpVersionMode::Inherit
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HttpVersionMode {
    #[default]
    Inherit,
    Auto,
    Http1,
    Http2,
}

impl std::fmt::Display for HttpVersionMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

impl HttpVersionMode {
    pub const ALL: [Self; 4] = [Self::Inherit, Self::Auto, Self::Http1, Self::Http2];

    pub fn label(self) -> &'static str {
        match self {
            Self::Inherit => "Inherit",
            Self::Auto => "Auto",
            Self::Http1 => "HTTP/1.1",
            Self::Http2 => "HTTP/2",
        }
    }
}

/// The document or folder a collection was imported from, and what the last
/// fetch of it returned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionSource {
    /// As typed, `{{variables}}` unexpanded. Empty for a local folder source.
    pub url: String,
    /// The format the document was read as, e.g. "OpenAPI spec".
    pub format: String,
    /// Milliseconds since the Unix epoch.
    pub fetched_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
    /// Sent with every fetch. Values are kept only as `{{variable}}`
    /// references, see [`crate::secrets::strip_source_secrets`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<KeyValue>,
    /// The OpenAPI `operationId` each request was made from, by request id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub operations: BTreeMap<String, String>,
    /// The local folder a Bruno project was imported from. Kept in the local
    /// database only; git files and exports omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_folder: Option<String>,
}

impl CollectionSource {
    /// Follows requests to the new ids `renamed` maps their old ones to;
    /// the `operationId`s of requests it doesn't name are dropped.
    pub fn rekey_operations(&mut self, renamed: &HashMap<String, String>) {
        self.operations = std::mem::take(&mut self.operations)
            .into_iter()
            .filter_map(|(id, operation)| Some((renamed.get(&id)?.clone(), operation)))
            .collect();
    }
}

/// Whether `id` may identify a collection. Ids name files in git
/// repositories, so only 1 to 64 ASCII letters, digits, `-` and `_` pass, and
/// never a name Windows reserves for a device.
pub fn is_valid_collection_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && !crate::text::is_windows_device_name(id)
}

impl Collection {
    /// An empty collection with a fresh id, created now.
    pub fn new(name: String) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            description: String::new(),
            created_at: crate::time::now_millis(),
            source: None,
            variables: Vec::new(),
            settings: None,
            tags: Vec::new(),
        }
    }

    /// The collection's settings, or defaults when it has none yet.
    pub fn settings_or_default(&self) -> CollectionSettings {
        self.settings.as_deref().cloned().unwrap_or_default()
    }
}

/// A request as saved in a collection, a history entry or a git file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedRequest {
    pub id: String,
    pub collection_id: String,
    /// The enclosing group, or `None` for a direct child of `collection_id`.
    #[serde(default)]
    pub group_id: Option<String>,
    /// Manual order among the siblings that share this request's parent.
    #[serde(default)]
    pub sort_order: i64,
    pub name: String,
    /// What this request does; shown in the docs generator.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub method: HttpMethod,
    pub url: String,
    pub headers: Vec<KeyValue>,
    pub params: Vec<KeyValue>,
    pub body: String,
    pub body_type: BodyType,
    /// GraphQL variables as typed (JSON text); the query itself is `body`.
    #[serde(default)]
    pub graphql_variables: String,
    /// GraphQL operation to run when the query defines more than one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub graphql_operation: String,
    pub auth_type: AuthType,
    pub bearer_token: String,
    pub basic_user: String,
    pub basic_pass: String,
    pub api_key_name: String,
    pub api_key_value: String,
    pub api_key_location: ApiKeyLocation,
    pub form_data_fields: Vec<FormField>,
    pub cookie_string: String,
    pub cookies: Vec<KeyValue>,
    #[serde(default)]
    pub jwt_secret: String,
    #[serde(default)]
    pub jwt_subject: String,
    #[serde(default = "default_jwt_algo")]
    pub jwt_algo: String,
    /// WSSE `UsernameToken` credentials; empty unless the scheme is used.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub wsse_username: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub wsse_password: String,
    /// OAuth 2.0 settings and cached token; empty/default unless the scheme
    /// is used. The token cache is a secret.
    #[serde(default, skip_serializing_if = "is_default_grant")]
    pub oauth2_grant: OAuth2Grant,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_authorization_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_access_token_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_refresh_token_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_client_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_client_secret: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_scope: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_username: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_password: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_redirect_uri: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_token_id: String,
    #[serde(default, skip_serializing_if = "is_default_placement")]
    pub oauth2_token_placement: TokenPlacement,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_token_prefix: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_token_param: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub oauth2_auto_fetch: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub oauth2_auto_refresh: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_access_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_refresh_token: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub oauth2_expires_at: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub oauth2_extra_params: Vec<KeyValue>,
    /// AWS Signature Version 4 settings; empty unless the scheme is used.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub aws_access_key_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub aws_secret_access_key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub aws_session_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub aws_region: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub aws_service: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub aws_profile_name: String,
    /// HTTP Digest credentials; empty unless the scheme is used.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub digest_username: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub digest_password: String,
    /// NTLM credentials; empty unless the scheme is used.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ntlm_username: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ntlm_password: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ntlm_domain: String,
    pub pre_request_script: String,
    /// Runs after the response arrives, before the test scripts.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub post_response_script: String,
    pub test_script: String,
    /// Per-request timeout; `None` uses the global one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// Per-request redirect policy; `None` follows redirects up to the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow_redirects: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_redirects: Option<usize>,
    /// Percent-encode the URL before sending (Bruno's `encodeUrl`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encode_url: Option<bool>,
    /// Per-request TLS certificate policy; `None` inherits the collection's
    /// setting (and then the app/CLI default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accept_invalid_certs: Option<bool>,
    /// Variables that apply to this request only (`{{name}}`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub request_vars: Vec<EnvVariable>,
    /// Tags on the request itself; the runner also inherits folder and
    /// collection tags.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Saved response examples attached to this request.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub examples: Vec<ResponseExample>,
}

/// A saved response example: the request that produced it (content only,
/// so it can't recurse back into a request's own examples) and the response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponseExample {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub request: SavedRequestSnapshot,
    pub response: ExampleResponse,
    #[serde(default)]
    pub created_at: i64,
}

/// The response half of a saved example.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExampleResponse {
    pub status: u16,
    pub status_text: String,
    /// Sorted header rows, so a saved example is stable on disk.
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub body_is_binary: bool,
    pub size: usize,
}

impl ExampleResponse {
    /// Captures `response` when it is a real response, not a failure.
    pub fn from_http_response(response: &super::response::HttpResponse) -> Option<Self> {
        response.error.is_none().then(|| {
            let mut headers: Vec<(String, String)> = response
                .headers
                .iter()
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect();
            headers.sort_by(|a, b| {
                a.0.to_ascii_lowercase()
                    .cmp(&b.0.to_ascii_lowercase())
                    .then_with(|| a.0.cmp(&b.0))
            });
            Self {
                status: response.status,
                status_text: response.status_text.clone(),
                headers,
                body: if response.is_binary {
                    String::new()
                } else {
                    response.body.clone()
                },
                body_is_binary: response.is_binary,
                size: response.body_size,
            }
        })
    }
}

impl ResponseExample {
    /// A new example named `name` with a fresh id and the current time.
    pub fn new(name: String, request: SavedRequestSnapshot, response: ExampleResponse) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            request,
            response,
            created_at: crate::time::now_millis(),
        }
    }
}

/// A request's content at the time an example was saved. Metadata (id,
/// placement, name, description, examples) stays on the request itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedRequestSnapshot {
    pub method: HttpMethod,
    pub url: String,
    pub headers: Vec<KeyValue>,
    pub params: Vec<KeyValue>,
    pub body: String,
    pub body_type: BodyType,
    pub graphql_variables: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub graphql_operation: String,
    pub auth_type: AuthType,
    pub bearer_token: String,
    pub basic_user: String,
    pub basic_pass: String,
    pub api_key_name: String,
    pub api_key_value: String,
    pub api_key_location: ApiKeyLocation,
    pub form_data_fields: Vec<FormField>,
    pub cookie_string: String,
    pub cookies: Vec<KeyValue>,
    pub jwt_secret: String,
    pub jwt_subject: String,
    pub jwt_algo: String,
    pub wsse_username: String,
    pub wsse_password: String,
    pub oauth2_grant: OAuth2Grant,
    pub oauth2_authorization_url: String,
    pub oauth2_access_token_url: String,
    pub oauth2_refresh_token_url: String,
    pub oauth2_client_id: String,
    pub oauth2_client_secret: String,
    pub oauth2_scope: String,
    pub oauth2_username: String,
    pub oauth2_password: String,
    pub oauth2_redirect_uri: String,
    pub oauth2_token_id: String,
    pub oauth2_token_placement: TokenPlacement,
    pub oauth2_token_prefix: String,
    pub oauth2_token_param: String,
    pub oauth2_auto_fetch: bool,
    pub oauth2_auto_refresh: bool,
    pub oauth2_access_token: String,
    pub oauth2_refresh_token: String,
    pub oauth2_expires_at: i64,
    pub oauth2_extra_params: Vec<KeyValue>,
    pub aws_access_key_id: String,
    pub aws_secret_access_key: String,
    pub aws_session_token: String,
    pub aws_region: String,
    pub aws_service: String,
    pub aws_profile_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub digest_username: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub digest_password: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ntlm_username: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ntlm_password: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ntlm_domain: String,
    pub pre_request_script: String,
    pub test_script: String,
    pub post_response_script: String,
    pub timeout_ms: Option<u64>,
    pub follow_redirects: Option<bool>,
    pub max_redirects: Option<usize>,
    pub encode_url: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accept_invalid_certs: Option<bool>,
    pub request_vars: Vec<EnvVariable>,
    pub tags: Vec<String>,
}

impl Default for SavedRequestSnapshot {
    fn default() -> Self {
        Self {
            method: HttpMethod::Get,
            url: String::new(),
            headers: Vec::new(),
            params: Vec::new(),
            body: String::new(),
            body_type: BodyType::None,
            graphql_variables: String::new(),
            graphql_operation: String::new(),
            auth_type: AuthType::None,
            bearer_token: String::new(),
            basic_user: String::new(),
            basic_pass: String::new(),
            api_key_name: String::new(),
            api_key_value: String::new(),
            api_key_location: ApiKeyLocation::Header,
            form_data_fields: Vec::new(),
            cookie_string: String::new(),
            cookies: Vec::new(),
            jwt_secret: String::new(),
            jwt_subject: String::new(),
            jwt_algo: default_jwt_algo(),
            wsse_username: String::new(),
            wsse_password: String::new(),
            oauth2_grant: OAuth2Grant::default(),
            oauth2_authorization_url: String::new(),
            oauth2_access_token_url: String::new(),
            oauth2_refresh_token_url: String::new(),
            oauth2_client_id: String::new(),
            oauth2_client_secret: String::new(),
            oauth2_scope: String::new(),
            oauth2_username: String::new(),
            oauth2_password: String::new(),
            oauth2_redirect_uri: String::new(),
            oauth2_token_id: String::new(),
            oauth2_token_placement: TokenPlacement::default(),
            oauth2_token_prefix: String::new(),
            oauth2_token_param: String::new(),
            oauth2_auto_fetch: false,
            oauth2_auto_refresh: false,
            oauth2_access_token: String::new(),
            oauth2_refresh_token: String::new(),
            oauth2_expires_at: 0,
            oauth2_extra_params: Vec::new(),
            aws_access_key_id: String::new(),
            aws_secret_access_key: String::new(),
            aws_session_token: String::new(),
            aws_region: String::new(),
            aws_service: String::new(),
            aws_profile_name: String::new(),
            digest_username: String::new(),
            digest_password: String::new(),
            ntlm_username: String::new(),
            ntlm_password: String::new(),
            ntlm_domain: String::new(),
            pre_request_script: String::new(),
            test_script: String::new(),
            post_response_script: String::new(),
            timeout_ms: None,
            follow_redirects: None,
            max_redirects: None,
            encode_url: None,
            accept_invalid_certs: None,
            request_vars: Vec::new(),
            tags: Vec::new(),
        }
    }
}

impl From<&SavedRequest> for SavedRequestSnapshot {
    fn from(request: &SavedRequest) -> Self {
        Self {
            method: request.method.clone(),
            url: request.url.clone(),
            headers: request.headers.clone(),
            params: request.params.clone(),
            body: request.body.clone(),
            body_type: request.body_type.clone(),
            graphql_variables: request.graphql_variables.clone(),
            graphql_operation: request.graphql_operation.clone(),
            auth_type: request.auth_type.clone(),
            bearer_token: request.bearer_token.clone(),
            basic_user: request.basic_user.clone(),
            basic_pass: request.basic_pass.clone(),
            api_key_name: request.api_key_name.clone(),
            api_key_value: request.api_key_value.clone(),
            api_key_location: request.api_key_location,
            form_data_fields: request.form_data_fields.clone(),
            cookie_string: request.cookie_string.clone(),
            cookies: request.cookies.clone(),
            jwt_secret: request.jwt_secret.clone(),
            jwt_subject: request.jwt_subject.clone(),
            jwt_algo: request.jwt_algo.clone(),
            wsse_username: request.wsse_username.clone(),
            wsse_password: request.wsse_password.clone(),
            oauth2_grant: request.oauth2_grant,
            oauth2_authorization_url: request.oauth2_authorization_url.clone(),
            oauth2_access_token_url: request.oauth2_access_token_url.clone(),
            oauth2_refresh_token_url: request.oauth2_refresh_token_url.clone(),
            oauth2_client_id: request.oauth2_client_id.clone(),
            oauth2_client_secret: request.oauth2_client_secret.clone(),
            oauth2_scope: request.oauth2_scope.clone(),
            oauth2_username: request.oauth2_username.clone(),
            oauth2_password: request.oauth2_password.clone(),
            oauth2_redirect_uri: request.oauth2_redirect_uri.clone(),
            oauth2_token_id: request.oauth2_token_id.clone(),
            oauth2_token_placement: request.oauth2_token_placement,
            oauth2_token_prefix: request.oauth2_token_prefix.clone(),
            oauth2_token_param: request.oauth2_token_param.clone(),
            oauth2_auto_fetch: request.oauth2_auto_fetch,
            oauth2_auto_refresh: request.oauth2_auto_refresh,
            oauth2_access_token: request.oauth2_access_token.clone(),
            oauth2_refresh_token: request.oauth2_refresh_token.clone(),
            oauth2_expires_at: request.oauth2_expires_at,
            oauth2_extra_params: request.oauth2_extra_params.clone(),
            aws_access_key_id: request.aws_access_key_id.clone(),
            aws_secret_access_key: request.aws_secret_access_key.clone(),
            aws_session_token: request.aws_session_token.clone(),
            aws_region: request.aws_region.clone(),
            aws_service: request.aws_service.clone(),
            aws_profile_name: request.aws_profile_name.clone(),
            digest_username: request.digest_username.clone(),
            digest_password: request.digest_password.clone(),
            ntlm_username: request.ntlm_username.clone(),
            ntlm_password: request.ntlm_password.clone(),
            ntlm_domain: request.ntlm_domain.clone(),
            pre_request_script: request.pre_request_script.clone(),
            test_script: request.test_script.clone(),
            post_response_script: request.post_response_script.clone(),
            timeout_ms: request.timeout_ms,
            follow_redirects: request.follow_redirects,
            max_redirects: request.max_redirects,
            encode_url: request.encode_url,
            accept_invalid_certs: request.accept_invalid_certs,
            request_vars: request.request_vars.clone(),
            tags: request.tags.clone(),
        }
    }
}

impl From<&crate::domain::model::Request> for SavedRequestSnapshot {
    fn from(request: &crate::domain::model::Request) -> Self {
        let auth = &request.auth;
        let body = &request.body;
        Self {
            method: request.method.clone(),
            url: request.url.clone(),
            headers: request.headers.clone(),
            params: request.params.clone(),
            body: body.text.clone(),
            body_type: body.kind.into(),
            graphql_variables: body.graphql_variables.clone(),
            graphql_operation: body.graphql_operation.clone(),
            auth_type: auth.active.into(),
            bearer_token: auth.bearer.token.clone(),
            basic_user: auth.basic.user.clone(),
            basic_pass: auth.basic.pass.clone(),
            api_key_name: auth.api_key.name.clone(),
            api_key_value: auth.api_key.value.clone(),
            api_key_location: auth.api_key.location,
            form_data_fields: body.form.clone(),
            cookie_string: auth.cookie.cookies.clone(),
            cookies: request.script_cookies.clone(),
            jwt_secret: auth.jwt.secret.clone(),
            jwt_subject: auth.jwt.subject.clone(),
            jwt_algo: default_jwt_algo(),
            wsse_username: auth.wsse.username.clone(),
            wsse_password: auth.wsse.password.clone(),
            oauth2_grant: auth.oauth2.grant,
            oauth2_authorization_url: auth.oauth2.authorization_url.clone(),
            oauth2_access_token_url: auth.oauth2.access_token_url.clone(),
            oauth2_refresh_token_url: auth.oauth2.refresh_token_url.clone(),
            oauth2_client_id: auth.oauth2.client_id.clone(),
            oauth2_client_secret: auth.oauth2.client_secret.clone(),
            oauth2_scope: auth.oauth2.scope.clone(),
            oauth2_username: auth.oauth2.username.clone(),
            oauth2_password: auth.oauth2.password.clone(),
            oauth2_redirect_uri: auth.oauth2.redirect_uri.clone(),
            oauth2_token_id: auth.oauth2.token_id.clone(),
            oauth2_token_placement: auth.oauth2.placement,
            oauth2_token_prefix: auth.oauth2.token_prefix.clone(),
            oauth2_token_param: auth.oauth2.token_param.clone(),
            oauth2_auto_fetch: auth.oauth2.auto_fetch,
            oauth2_auto_refresh: auth.oauth2.auto_refresh,
            oauth2_access_token: auth.oauth2.token.access_token.clone(),
            oauth2_refresh_token: auth.oauth2.token.refresh_token.clone(),
            oauth2_expires_at: auth.oauth2.token.expires_at,
            oauth2_extra_params: auth.oauth2.extra_params.clone(),
            aws_access_key_id: auth.aws_v4.access_key_id.clone(),
            aws_secret_access_key: auth.aws_v4.secret_access_key.clone(),
            aws_session_token: auth.aws_v4.session_token.clone(),
            aws_region: auth.aws_v4.region.clone(),
            aws_service: auth.aws_v4.service.clone(),
            aws_profile_name: auth.aws_v4.profile_name.clone(),
            digest_username: auth.digest.username.clone(),
            digest_password: auth.digest.password.clone(),
            ntlm_username: auth.ntlm.username.clone(),
            ntlm_password: auth.ntlm.password.clone(),
            ntlm_domain: auth.ntlm.domain.clone(),
            pre_request_script: request.scripts.pre_request.clone(),
            test_script: request.scripts.test.clone(),
            post_response_script: request.scripts.post_response.clone(),
            timeout_ms: request.timeout_ms,
            follow_redirects: request.follow_redirects,
            max_redirects: request.max_redirects,
            encode_url: request.encode_url,
            accept_invalid_certs: request.accept_invalid_certs,
            request_vars: request.request_vars.clone(),
            tags: request.tags.clone(),
        }
    }
}

impl SavedRequestSnapshot {
    /// Copies the snapshot's content onto `request`, leaving its identity,
    /// placement, description and examples alone.
    pub fn apply_to(&self, request: &mut SavedRequest) {
        request.method = self.method.clone();
        request.url.clone_from(&self.url);
        request.headers.clone_from(&self.headers);
        request.params.clone_from(&self.params);
        request.body.clone_from(&self.body);
        request.body_type = self.body_type.clone();
        request
            .graphql_variables
            .clone_from(&self.graphql_variables);
        request
            .graphql_operation
            .clone_from(&self.graphql_operation);
        request.auth_type = self.auth_type.clone();
        request.bearer_token.clone_from(&self.bearer_token);
        request.basic_user.clone_from(&self.basic_user);
        request.basic_pass.clone_from(&self.basic_pass);
        request.api_key_name.clone_from(&self.api_key_name);
        request.api_key_value.clone_from(&self.api_key_value);
        request.api_key_location = self.api_key_location;
        request.form_data_fields.clone_from(&self.form_data_fields);
        request.cookie_string.clone_from(&self.cookie_string);
        request.cookies.clone_from(&self.cookies);
        request.jwt_secret.clone_from(&self.jwt_secret);
        request.jwt_subject.clone_from(&self.jwt_subject);
        request.jwt_algo.clone_from(&self.jwt_algo);
        request.wsse_username.clone_from(&self.wsse_username);
        request.wsse_password.clone_from(&self.wsse_password);
        request.oauth2_grant = self.oauth2_grant;
        request
            .oauth2_authorization_url
            .clone_from(&self.oauth2_authorization_url);
        request
            .oauth2_access_token_url
            .clone_from(&self.oauth2_access_token_url);
        request
            .oauth2_refresh_token_url
            .clone_from(&self.oauth2_refresh_token_url);
        request.oauth2_client_id.clone_from(&self.oauth2_client_id);
        request
            .oauth2_client_secret
            .clone_from(&self.oauth2_client_secret);
        request.oauth2_scope.clone_from(&self.oauth2_scope);
        request.oauth2_username.clone_from(&self.oauth2_username);
        request.oauth2_password.clone_from(&self.oauth2_password);
        request
            .oauth2_redirect_uri
            .clone_from(&self.oauth2_redirect_uri);
        request.oauth2_token_id.clone_from(&self.oauth2_token_id);
        request.oauth2_token_placement = self.oauth2_token_placement;
        request
            .oauth2_token_prefix
            .clone_from(&self.oauth2_token_prefix);
        request
            .oauth2_token_param
            .clone_from(&self.oauth2_token_param);
        request.oauth2_auto_fetch = self.oauth2_auto_fetch;
        request.oauth2_auto_refresh = self.oauth2_auto_refresh;
        request
            .oauth2_access_token
            .clone_from(&self.oauth2_access_token);
        request
            .oauth2_refresh_token
            .clone_from(&self.oauth2_refresh_token);
        request.oauth2_expires_at = self.oauth2_expires_at;
        request
            .oauth2_extra_params
            .clone_from(&self.oauth2_extra_params);
        request
            .aws_access_key_id
            .clone_from(&self.aws_access_key_id);
        request
            .aws_secret_access_key
            .clone_from(&self.aws_secret_access_key);
        request
            .aws_session_token
            .clone_from(&self.aws_session_token);
        request.aws_region.clone_from(&self.aws_region);
        request.aws_service.clone_from(&self.aws_service);
        request.aws_profile_name.clone_from(&self.aws_profile_name);
        request.digest_username.clone_from(&self.digest_username);
        request.digest_password.clone_from(&self.digest_password);
        request.ntlm_username.clone_from(&self.ntlm_username);
        request.ntlm_password.clone_from(&self.ntlm_password);
        request.ntlm_domain.clone_from(&self.ntlm_domain);
        request
            .pre_request_script
            .clone_from(&self.pre_request_script);
        request.test_script.clone_from(&self.test_script);
        request
            .post_response_script
            .clone_from(&self.post_response_script);
        request.timeout_ms = self.timeout_ms;
        request.follow_redirects = self.follow_redirects;
        request.max_redirects = self.max_redirects;
        request.encode_url = self.encode_url;
        request.accept_invalid_certs = self.accept_invalid_certs;
        request.request_vars.clone_from(&self.request_vars);
        request.tags.clone_from(&self.tags);
    }

    /// A request with this content, under the given identity and placement.
    pub fn to_saved(
        &self,
        id: String,
        collection_id: String,
        group_id: Option<String>,
        name: String,
    ) -> SavedRequest {
        let mut request = SavedRequest::new_in_group(collection_id, group_id, name, 0);
        request.id = id;
        self.apply_to(&mut request);
        request
    }
}

impl SavedRequest {
    /// A copy of this request under a fresh id, in `collection_id`, named `name`.
    pub fn duplicate_in(&self, collection_id: String, name: String) -> Self {
        let mut copy = Self {
            id: uuid::Uuid::new_v4().to_string(),
            collection_id,
            name,
            ..self.clone()
        };
        for example in &mut copy.examples {
            example.id = uuid::Uuid::new_v4().to_string();
        }
        copy
    }

    /// An empty GET request directly under `collection_id`.
    pub fn new_in(collection_id: String, name: String) -> Self {
        Self::new_in_group(collection_id, None, name, 0)
    }

    /// An empty GET request under `group_id` (or the collection itself), at
    /// position `sort_order` among its siblings.
    pub fn new_in_group(
        collection_id: String,
        group_id: Option<String>,
        name: String,
        sort_order: i64,
    ) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            collection_id,
            group_id,
            sort_order,
            name,
            description: String::new(),
            method: HttpMethod::Get,
            url: String::new(),
            headers: Vec::new(),
            params: Vec::new(),
            body: String::new(),
            body_type: BodyType::None,
            graphql_variables: String::new(),
            graphql_operation: String::new(),
            auth_type: AuthType::None,
            bearer_token: String::new(),
            basic_user: String::new(),
            basic_pass: String::new(),
            api_key_name: String::new(),
            api_key_value: String::new(),
            api_key_location: ApiKeyLocation::Header,
            form_data_fields: Vec::new(),
            cookie_string: String::new(),
            cookies: Vec::new(),
            jwt_secret: String::new(),
            jwt_subject: String::new(),
            jwt_algo: default_jwt_algo(),
            wsse_username: String::new(),
            wsse_password: String::new(),
            oauth2_grant: OAuth2Grant::default(),
            oauth2_authorization_url: String::new(),
            oauth2_access_token_url: String::new(),
            oauth2_refresh_token_url: String::new(),
            oauth2_client_id: String::new(),
            oauth2_client_secret: String::new(),
            oauth2_scope: String::new(),
            oauth2_username: String::new(),
            oauth2_password: String::new(),
            oauth2_redirect_uri: String::new(),
            oauth2_token_id: String::new(),
            oauth2_token_placement: TokenPlacement::default(),
            oauth2_token_prefix: String::new(),
            oauth2_token_param: String::new(),
            oauth2_auto_fetch: false,
            oauth2_auto_refresh: false,
            oauth2_access_token: String::new(),
            oauth2_refresh_token: String::new(),
            oauth2_expires_at: 0,
            oauth2_extra_params: Vec::new(),
            aws_access_key_id: String::new(),
            aws_secret_access_key: String::new(),
            aws_session_token: String::new(),
            aws_region: String::new(),
            aws_service: String::new(),
            aws_profile_name: String::new(),
            digest_username: String::new(),
            digest_password: String::new(),
            ntlm_username: String::new(),
            ntlm_password: String::new(),
            ntlm_domain: String::new(),
            pre_request_script: String::new(),
            post_response_script: String::new(),
            test_script: String::new(),
            timeout_ms: None,
            follow_redirects: None,
            max_redirects: None,
            encode_url: None,
            accept_invalid_certs: None,
            request_vars: Vec::new(),
            tags: Vec::new(),
            examples: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CollectionProxy, KeyValue, ProxyMode, is_valid_collection_id, merge_collection_headers,
    };
    use crate::domain::proxy::ResolvedProxy;

    fn row(key: &str, value: &str, enabled: bool) -> KeyValue {
        KeyValue {
            id: key.to_owned(),
            key: key.to_owned(),
            value: value.to_owned(),
            enabled,
        }
    }

    #[test]
    fn collection_headers_fill_in_missing_names_and_the_request_wins() {
        let mut headers = vec![
            row("Accept", "application/json", true),
            row("X-Off", "request", false),
            row("X-Col", "request", false),
        ];
        let collection = [
            row("accept", "text/event-stream", true),
            row("X-Col", "collection", true),
            row("X-Off", "collection", true),
            row("", "blank", true),
            row("X-Disabled", "dropped", false),
            row("X-New", "added", true),
        ];
        merge_collection_headers(&mut headers, &collection);
        let kept: Vec<(&str, &str)> = headers
            .iter()
            .filter(|h| h.enabled && !h.key.is_empty())
            .map(|h| (h.key.as_str(), h.value.as_str()))
            .collect();
        assert_eq!(
            kept,
            [
                ("Accept", "application/json"),
                ("X-Col", "collection"),
                ("X-Off", "collection"),
                ("X-New", "added"),
            ]
        );
    }

    #[test]
    fn collection_proxy_modes_inherit_override_or_disable() {
        let inherited = ResolvedProxy::Custom(crate::domain::proxy::ProxyEndpoint {
            protocol: "http".into(),
            hostname: "global.proxy".into(),
            port: "8080".into(),
            username: String::new(),
            password: String::new(),
            auth_enabled: false,
            bypass_proxy: String::new(),
        });
        let inherit = CollectionProxy::default();
        assert_eq!(inherit.resolve(&inherited), inherited);
        let off = CollectionProxy {
            mode: ProxyMode::Off,
            ..CollectionProxy::default()
        };
        assert_eq!(off.resolve(&inherited), ResolvedProxy::Off);
        let custom = CollectionProxy {
            mode: ProxyMode::Custom,
            protocol: "socks5".into(),
            hostname: "local.proxy".into(),
            port: "1080".into(),
            username: "u".into(),
            password: "p".into(),
            auth_enabled: true,
            bypass_proxy: "localhost".into(),
        };
        assert_eq!(
            custom.resolve(&inherited),
            ResolvedProxy::Custom(crate::domain::proxy::ProxyEndpoint {
                protocol: "socks5".into(),
                hostname: "local.proxy".into(),
                port: "1080".into(),
                username: "u".into(),
                password: "p".into(),
                auth_enabled: true,
                bypass_proxy: "localhost".into(),
            })
        );
    }

    #[test]
    fn collection_certificate_policy_resolves_request_over_collection() {
        use super::{CollectionSettings, SavedRequest, SavedRequestSnapshot};

        let settings = CollectionSettings {
            accept_invalid_certs: Some(true),
            ..CollectionSettings::default()
        };
        assert_eq!(settings.resolve_accept_invalid_certs(None), Some(true));
        assert_eq!(
            settings.resolve_accept_invalid_certs(Some(false)),
            Some(false)
        );
        assert!(!settings.is_empty());
        let inherit = CollectionSettings::default();
        assert_eq!(inherit.resolve_accept_invalid_certs(None), None);
        assert_eq!(inherit.resolve_accept_invalid_certs(Some(true)), Some(true));
        assert!(inherit.is_empty());

        let mut saved = SavedRequest::new_in("col".into(), "r".into());
        saved.accept_invalid_certs = Some(true);
        let snapshot = SavedRequestSnapshot::from(&saved);
        assert_eq!(snapshot.accept_invalid_certs, Some(true));
        let restored = snapshot.to_saved(
            saved.id.clone(),
            saved.collection_id.clone(),
            saved.group_id.clone(),
            saved.name.clone(),
        );
        assert_eq!(restored.accept_invalid_certs, Some(true));
        let json = serde_json::to_string(&snapshot).unwrap();
        assert!(json.contains("\"accept_invalid_certs\":true"), "{json}");
        let inherit_snapshot = SavedRequestSnapshot::default();
        let json = serde_json::to_string(&inherit_snapshot).unwrap();
        assert!(!json.contains("accept_invalid_certs"), "{json}");

        // Older snapshots without the field still read, and `None` is omitted.
        let legacy: SavedRequestSnapshot = serde_json::from_str(r#"{"url":"x"}"#).unwrap();
        assert_eq!(legacy.accept_invalid_certs, None);
        saved.accept_invalid_certs = None;
        let json = serde_json::to_string(&saved).unwrap();
        assert!(!json.contains("accept_invalid_certs"), "{json}");
        saved.accept_invalid_certs = Some(false);
        let json = serde_json::to_string(&saved).unwrap();
        assert!(json.contains("\"accept_invalid_certs\":false"), "{json}");
    }

    #[test]
    fn collection_ids_are_safe_file_names() {
        assert!(is_valid_collection_id(
            "9e8d7c6b-5a4f-4e3d-8c2b-1a0f9e8d7c6b"
        ));
        assert!(is_valid_collection_id("col_storefront-2"));
        assert!(is_valid_collection_id(&"a".repeat(64)));
        for bad in [
            "",
            "../../x",
            "/etc/passwd",
            "a/b",
            "a\\b",
            "a.b",
            "con",
            "Nul",
            "é",
            &"a".repeat(65),
        ] {
            assert!(!is_valid_collection_id(bad), "{bad:?}");
        }
    }
}
