//! Which saved values are credentials, so a shared file can leave them out.

use crate::domain::collection::{
    CollectionAuth, CollectionSettings, CollectionSource, SavedRequest, SavedRequestSnapshot,
};
use crate::domain::environment::EnvVariable;
use crate::domain::group::{ImportedCollection, ImportedGroup};
use crate::template::{has_placeholder, is_only_placeholders};
use crate::url::{decode_query_component, split_fragment, userinfo_password};

/// Whether `value` is a credential to leave out of a shared file. A value
/// that is only `{{variable}}` placeholders names where the secret is kept
/// rather than holding it, so it isn't one.
pub fn is_secret_value(value: &str) -> bool {
    !value.trim().is_empty() && !is_only_placeholders(value)
}

/// What the last word of a credential's name ends with.
const CREDENTIAL_WORDS: [&str; 12] = [
    "auth",
    "authorization",
    "cookie",
    "jwt",
    "key",
    "passwd",
    "password",
    "secret",
    "session",
    "sig",
    "signature",
    "token",
];

/// Names that end like a credential's but hold none.
const NOT_CREDENTIALS: [&str; 2] = ["idempotency-key", "sec-websocket-key"];

/// Whether a header or query param called `name` holds a credential, going
/// by the last word of its name, any case: `Authorization`, `X-Api-Key`,
/// `apikey`, `Private-Token`, `Ocp-Apim-Subscription-Key` and
/// `client_secret` do; `X-Api-Key-Id`, `Content-Type` and `Keep-Alive`
/// don't.
pub fn is_credential_name(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    let last = name
        .rsplit(|c: char| !c.is_ascii_alphanumeric())
        .next()
        .unwrap_or_default();
    CREDENTIAL_WORDS.iter().any(|word| last.ends_with(word))
        && !NOT_CREDENTIALS.iter().any(|other| name.ends_with(other))
}

/// Blanks every credential [`is_secret_value`] flags in `request`: the
/// bearer token, Basic password, API key value, JWT secret, Cookie auth
/// string, WSSE password, OAuth 2.0 client secret, password and cached
/// tokens, AWS secret key and session token, and Digest/NTLM passwords
/// whichever auth is active,
/// every cookie row's value, the value of each header row
/// [`is_credential_name`] flags, and the password in the URL's
/// `user:password@`. Names, enabled flags and row order stay. Params are
/// left alone, so a value typed into one stays.
pub fn strip_secrets(request: &mut SavedRequest) {
    strip_content_secrets(
        &mut request.url,
        &mut request.headers,
        &mut request.cookies,
        [
            &mut request.bearer_token,
            &mut request.basic_pass,
            &mut request.api_key_value,
            &mut request.jwt_secret,
            &mut request.cookie_string,
            &mut request.wsse_password,
            &mut request.oauth2_client_secret,
            &mut request.oauth2_password,
            &mut request.oauth2_access_token,
            &mut request.oauth2_refresh_token,
            &mut request.aws_secret_access_key,
            &mut request.aws_session_token,
            &mut request.digest_password,
            &mut request.ntlm_password,
        ],
    );
    strip_variable_secrets(&mut request.request_vars);
    for example in &mut request.examples {
        strip_snapshot_secrets(&mut example.request);
        for (name, value) in &mut example.response.headers {
            if is_credential_name(name) && is_secret_value(value) {
                value.clear();
            }
        }
    }
}

/// Blanks the value of every variable marked secret. The name, flags and
/// kind stay so the row still exists locally.
pub fn strip_variable_secrets(rows: &mut [EnvVariable]) {
    for row in rows {
        if row.secret {
            row.value.clear();
        }
    }
}

/// Blanks the values of every secret variable in `collection` and its
/// folders, settings response variables and request variables. Exports call
/// this even with `include_secrets` on: secret variables never leave local
/// storage.
pub fn strip_secret_variables(collection: &mut ImportedCollection) {
    strip_variable_secrets(&mut collection.collection.variables);
    if let Some(settings) = &mut collection.collection.settings {
        strip_variable_secrets(&mut settings.response_vars);
    }
    collection
        .requests
        .iter_mut()
        .for_each(strip_request_variable_secrets);
    collection
        .groups
        .iter_mut()
        .for_each(strip_group_secret_variables);
}

fn strip_request_variable_secrets(request: &mut SavedRequest) {
    strip_variable_secrets(&mut request.request_vars);
    for example in &mut request.examples {
        strip_variable_secrets(&mut example.request.request_vars);
    }
}

fn strip_group_secret_variables(group: &mut ImportedGroup) {
    strip_variable_secrets(&mut group.variables);
    group
        .requests
        .iter_mut()
        .for_each(strip_request_variable_secrets);
    group
        .groups
        .iter_mut()
        .for_each(strip_group_secret_variables);
}

/// Blanks every credential in a snapshot, the way [`strip_secrets`] does
/// for a request itself.
pub fn strip_snapshot_secrets(snapshot: &mut SavedRequestSnapshot) {
    strip_content_secrets(
        &mut snapshot.url,
        &mut snapshot.headers,
        &mut snapshot.cookies,
        [
            &mut snapshot.bearer_token,
            &mut snapshot.basic_pass,
            &mut snapshot.api_key_value,
            &mut snapshot.jwt_secret,
            &mut snapshot.cookie_string,
            &mut snapshot.wsse_password,
            &mut snapshot.oauth2_client_secret,
            &mut snapshot.oauth2_password,
            &mut snapshot.oauth2_access_token,
            &mut snapshot.oauth2_refresh_token,
            &mut snapshot.aws_secret_access_key,
            &mut snapshot.aws_session_token,
            &mut snapshot.digest_password,
            &mut snapshot.ntlm_password,
        ],
    );
    strip_variable_secrets(&mut snapshot.request_vars);
}

fn strip_content_secrets(
    url: &mut String,
    headers: &mut [crate::domain::request::KeyValue],
    cookies: &mut [crate::domain::request::KeyValue],
    auth: [&mut String; 14],
) {
    let cookies = cookies.iter_mut().map(|row| &mut row.value);
    let headers = headers
        .iter_mut()
        .filter(|row| is_credential_name(&row.key))
        .map(|row| &mut row.value);
    for value in auth.into_iter().chain(cookies).chain(headers) {
        if is_secret_value(value) {
            value.clear();
        }
    }
    if let Some(password) = userinfo_password(url)
        && is_secret_value(&url[password.clone()])
    {
        url.replace_range(password.start - 1..password.end, "");
    }
}

/// `url` safe to print: the password in its `user:password@` and the value
/// of each query param [`is_credential_name`] flags are masked.
pub fn redact_url(url: &str) -> String {
    const MASK: &str = "***";
    let (before, fragment) = split_fragment(url);
    let (base, query) = match before.split_once('?') {
        Some((base, query)) => (base, Some(query)),
        None => (before, None),
    };
    let mut out = String::with_capacity(url.len());
    match userinfo_password(base) {
        Some(password) if is_secret_value(&base[password.clone()]) => {
            out.push_str(&base[..password.start]);
            out.push_str(MASK);
            out.push_str(&base[password.end..]);
        }
        _ => out.push_str(base),
    }
    if let Some(query) = query {
        let pairs: Vec<String> = query
            .split('&')
            .map(|pair| match pair.split_once('=') {
                Some((name, value))
                    if is_credential_name(&decode_query_component(name))
                        && is_secret_value(value) =>
                {
                    format!("{name}={MASK}")
                }
                _ => pair.to_owned(),
            })
            .collect();
        out.push('?');
        out.push_str(&pairs.join("&"));
    }
    out.push_str(fragment);
    out
}

/// Blanks every header value of `source` that names no `{{variable}}`.
/// Its headers exist to authenticate the fetch, so any literal value is
/// taken for a credential, while `Bearer {{token}}` keeps the token where
/// it is kept.
pub fn strip_source_secrets(source: &mut CollectionSource) {
    for row in &mut source.headers {
        if !has_placeholder(&row.value) {
            row.value.clear();
        }
    }
}

/// Blanks the credentials a collection's settings hold: every auth scheme's
/// token, password, API key, JWT secret and cookie string; the proxy
/// password; client-certificate passphrases; and credential-named header
/// rows. Names and `{{variable}}` references stay.
pub fn strip_collection_settings_secrets(settings: &mut CollectionSettings) {
    let auth = [
        &mut settings.auth.bearer_token,
        &mut settings.auth.basic_pass,
        &mut settings.auth.api_key_value,
        &mut settings.auth.jwt_secret,
        &mut settings.auth.cookie_string,
        &mut settings.auth.wsse_password,
        &mut settings.auth.oauth2_client_secret,
        &mut settings.auth.oauth2_password,
        &mut settings.auth.oauth2_access_token,
        &mut settings.auth.oauth2_refresh_token,
        &mut settings.auth.aws_secret_access_key,
        &mut settings.auth.aws_session_token,
        &mut settings.auth.digest_password,
        &mut settings.auth.ntlm_password,
    ];
    let headers = settings
        .headers
        .iter_mut()
        .filter(|row| is_credential_name(&row.key))
        .map(|row| &mut row.value);
    let passphrases = settings
        .client_certificates
        .iter_mut()
        .map(|cert| &mut cert.passphrase);
    for value in auth
        .into_iter()
        .chain(headers)
        .chain([&mut settings.proxy.password])
        .chain(passphrases)
    {
        if is_secret_value(value) {
            value.clear();
        }
    }
}

/// [`strip_secrets`] for every request in `collection`, folders included,
/// [`strip_collection_settings_secrets`] for its settings, and
/// [`strip_source_secrets`] for its source.
pub fn strip_collection_secrets(collection: &mut ImportedCollection) {
    strip_secret_variables(collection);
    if let Some(source) = &mut collection.collection.source {
        strip_source_secrets(source);
    }
    if let Some(settings) = &mut collection.collection.settings {
        strip_collection_settings_secrets(settings);
    }
    collection.requests.iter_mut().for_each(strip_secrets);
    collection.groups.iter_mut().for_each(strip_group_secrets);
}

/// Clears the local folder a collection was imported from. Git files and
/// exports keep the source metadata but never a path that only exists on one
/// machine.
pub fn strip_collection_local_source(collection: &mut ImportedCollection) {
    if let Some(source) = &mut collection.collection.source {
        source.local_folder = None;
    }
}

/// Blanks the credentials a folder's inherited auth holds, like
/// [`strip_collection_settings_secrets`] does for a collection's.
pub fn strip_group_auth_secrets(auth: &mut CollectionAuth) {
    for value in [
        &mut auth.bearer_token,
        &mut auth.basic_pass,
        &mut auth.api_key_value,
        &mut auth.jwt_secret,
        &mut auth.cookie_string,
        &mut auth.wsse_password,
        &mut auth.oauth2_client_secret,
        &mut auth.oauth2_password,
        &mut auth.oauth2_access_token,
        &mut auth.oauth2_refresh_token,
        &mut auth.aws_secret_access_key,
        &mut auth.aws_session_token,
        &mut auth.digest_password,
        &mut auth.ntlm_password,
    ] {
        if is_secret_value(value) {
            value.clear();
        }
    }
}

fn strip_group_secrets(group: &mut ImportedGroup) {
    if let Some(auth) = &mut group.auth {
        strip_group_auth_secrets(auth);
    }
    strip_variable_secrets(&mut group.variables);
    group.requests.iter_mut().for_each(strip_secrets);
    group.groups.iter_mut().for_each(strip_group_secrets);
}

/// `text` with every value in `secrets` masked as `****`, longest values
/// first so a shorter value can't split a longer one. An empty value is
/// ignored.
pub fn mask_secrets(text: &str, secrets: &[String]) -> String {
    let mut values: Vec<&str> = secrets
        .iter()
        .map(String::as_str)
        .filter(|value| !value.is_empty())
        .collect();
    values.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    values.dedup();
    let mut out = text.to_owned();
    for value in values {
        out = out.replace(value, "****");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::request::KeyValue;

    fn row(key: &str, value: &str, enabled: bool) -> KeyValue {
        KeyValue {
            id: key.into(),
            key: key.into(),
            value: value.into(),
            enabled,
        }
    }

    fn rows(rows: &[KeyValue]) -> Vec<(&str, &str, bool)> {
        rows.iter()
            .map(|r| (r.key.as_str(), r.value.as_str(), r.enabled))
            .collect()
    }

    #[test]
    fn placeholders_are_references_not_secrets() {
        assert!(is_secret_value("hunter2"));
        assert!(is_secret_value("Bearer {{token}}"));
        assert!(is_secret_value("{{user}}:{{pass}}"));
        assert!(!is_secret_value("{{token}}"));
        assert!(!is_secret_value(" {{a}}{{b}} "));
        assert!(!is_secret_value(""));
    }

    #[test]
    fn every_credential_is_blanked_and_references_are_kept() {
        let mut request = SavedRequest::new_in("c".into(), "r".into());
        request.bearer_token = "t0k".into();
        request.basic_user = "admin".into();
        request.basic_pass = "{{password}}".into();
        request.api_key_name = "X-Key".into();
        request.api_key_value = "k3y".into();
        request.jwt_secret = "signing".into();
        request.jwt_subject = "user-1".into();
        request.cookie_string = "sid=abc".into();
        request.wsse_username = "wsse-user".into();
        request.wsse_password = "wsse-pass".into();
        request.oauth2_client_id = "client-id".into();
        request.oauth2_client_secret = "client-secret".into();
        request.oauth2_username = "oauth-user".into();
        request.oauth2_password = "{{oauth_password}}".into();
        request.oauth2_access_token = "access-token".into();
        request.oauth2_refresh_token = "refresh-token".into();
        request.aws_access_key_id = "AKIAEXAMPLE".into();
        request.aws_secret_access_key = "aws-secret".into();
        request.aws_session_token = "aws-session".into();
        request.digest_username = "digest-user".into();
        request.digest_password = "digest-pass".into();
        request.ntlm_username = "ntlm-user".into();
        request.ntlm_password = "ntlm-pass".into();
        request.ntlm_domain = "CORP".into();

        strip_secrets(&mut request);

        assert_eq!(request.bearer_token, "");
        assert_eq!(request.basic_pass, "{{password}}");
        assert_eq!(request.api_key_value, "");
        assert_eq!(request.jwt_secret, "");
        assert_eq!(request.cookie_string, "");
        assert_eq!(request.wsse_password, "");
        assert_eq!(request.wsse_username, "wsse-user");
        assert_eq!(request.oauth2_client_id, "client-id");
        assert_eq!(request.oauth2_client_secret, "");
        assert_eq!(request.oauth2_username, "oauth-user");
        assert_eq!(request.oauth2_password, "{{oauth_password}}");
        assert_eq!(request.oauth2_access_token, "");
        assert_eq!(request.oauth2_refresh_token, "");
        assert_eq!(request.aws_access_key_id, "AKIAEXAMPLE");
        assert_eq!(request.aws_secret_access_key, "");
        assert_eq!(request.aws_session_token, "");
        assert_eq!(
            (
                request.digest_username.as_str(),
                request.digest_password.as_str(),
            ),
            ("digest-user", "")
        );
        assert_eq!(
            (
                request.ntlm_username.as_str(),
                request.ntlm_password.as_str(),
                request.ntlm_domain.as_str(),
            ),
            ("ntlm-user", "", "CORP")
        );
        assert_eq!(
            (
                request.basic_user.as_str(),
                request.api_key_name.as_str(),
                request.jwt_subject.as_str()
            ),
            ("admin", "X-Key", "user-1")
        );
    }

    #[test]
    fn folder_auth_credentials_are_blanked_and_references_kept() {
        use crate::domain::collection::CollectionAuth;
        let mut auth = CollectionAuth {
            auth_type: crate::domain::request::AuthType::OAuth2,
            oauth2_client_id: "client-id".into(),
            oauth2_client_secret: "client-secret".into(),
            oauth2_username: "oauth-user".into(),
            oauth2_password: "oauth-pass".into(),
            oauth2_access_token: "access".into(),
            oauth2_refresh_token: "refresh".into(),
            aws_access_key_id: "AKIAEXAMPLE".into(),
            aws_secret_access_key: "aws-secret".into(),
            aws_session_token: "aws-session".into(),
            digest_username: "digest-user".into(),
            digest_password: "digest-pass".into(),
            ntlm_username: "ntlm-user".into(),
            ntlm_password: "ntlm-pass".into(),
            ntlm_domain: "CORP".into(),
            ..CollectionAuth::default()
        };
        auth.oauth2_password = "{{oauth_password}}".into();
        strip_group_auth_secrets(&mut auth);
        assert_eq!(
            (
                auth.oauth2_client_id.as_str(),
                auth.oauth2_client_secret.as_str(),
                auth.oauth2_username.as_str(),
                auth.oauth2_password.as_str(),
                auth.oauth2_access_token.as_str(),
                auth.oauth2_refresh_token.as_str(),
            ),
            ("client-id", "", "oauth-user", "{{oauth_password}}", "", "")
        );
        assert_eq!(
            (
                auth.aws_access_key_id.as_str(),
                auth.aws_secret_access_key.as_str(),
                auth.aws_session_token.as_str(),
            ),
            ("AKIAEXAMPLE", "", "")
        );
        assert_eq!(
            (
                auth.digest_username.as_str(),
                auth.digest_password.as_str(),
                auth.ntlm_username.as_str(),
                auth.ntlm_password.as_str(),
                auth.ntlm_domain.as_str(),
            ),
            ("digest-user", "", "ntlm-user", "", "CORP")
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn collection_settings_credentials_are_blanked_and_references_kept() {
        use crate::domain::collection::{
            ClientCertificate, Collection, CollectionAuth, CollectionProxy,
        };
        let settings = CollectionSettings {
            auth: CollectionAuth {
                auth_type: crate::domain::request::AuthType::Bearer,
                bearer_token: "t0k".into(),
                basic_pass: "{{password}}".into(),
                api_key_value: "k3y".into(),
                cookie_string: "sid=abc".into(),
                jwt_secret: "signing".into(),
                jwt_subject: "user-1".into(),
                wsse_username: "wsse-user".into(),
                wsse_password: "wsse-pass".into(),
                oauth2_client_id: "client-id".into(),
                oauth2_client_secret: "client-secret".into(),
                oauth2_password: "{{oauth_password}}".into(),
                oauth2_access_token: "access-token".into(),
                oauth2_refresh_token: "refresh-token".into(),
                aws_access_key_id: "AKIAEXAMPLE".into(),
                aws_secret_access_key: "aws-secret".into(),
                aws_session_token: "aws-session".into(),
                digest_username: "digest-user".into(),
                digest_password: "digest-pass".into(),
                ntlm_username: "ntlm-user".into(),
                ntlm_password: "ntlm-pass".into(),
                ntlm_domain: "CORP".into(),
                ..CollectionAuth::default()
            },
            headers: vec![
                row("Authorization", "Bearer t0k", true),
                row("X-Tag", "keep-me", true),
                row("X-Api-Key", "{{key}}", true),
            ],
            proxy: CollectionProxy {
                password: "proxy-secret".into(),
                username: "proxy-user".into(),
                ..CollectionProxy::default()
            },
            client_certificates: vec![ClientCertificate {
                domain: "api.example.com".into(),
                passphrase: "cert-pass".into(),
                ..ClientCertificate::default()
            }],
            ..Default::default()
        };
        let mut collection = ImportedCollection {
            collection: Collection {
                settings: Some(Box::new(settings)),
                ..Collection::new("c".into())
            },
            requests: Vec::new(),
            groups: Vec::new(),
        };

        strip_collection_secrets(&mut collection);

        let settings = collection.collection.settings.unwrap();
        assert_eq!(
            (
                settings.auth.bearer_token.as_str(),
                settings.auth.basic_pass.as_str(),
                settings.auth.api_key_value.as_str(),
                settings.auth.cookie_string.as_str(),
                settings.auth.jwt_secret.as_str(),
                settings.auth.jwt_subject.as_str(),
                settings.auth.wsse_password.as_str(),
                settings.auth.wsse_username.as_str(),
            ),
            ("", "{{password}}", "", "", "", "user-1", "", "wsse-user")
        );
        assert_eq!(
            (
                settings.auth.oauth2_client_id.as_str(),
                settings.auth.oauth2_client_secret.as_str(),
                settings.auth.oauth2_password.as_str(),
                settings.auth.oauth2_access_token.as_str(),
                settings.auth.oauth2_refresh_token.as_str(),
                settings.auth.aws_access_key_id.as_str(),
                settings.auth.aws_secret_access_key.as_str(),
                settings.auth.aws_session_token.as_str(),
            ),
            (
                "client-id",
                "",
                "{{oauth_password}}",
                "",
                "",
                "AKIAEXAMPLE",
                "",
                "",
            )
        );
        assert_eq!(
            (
                settings.auth.digest_username.as_str(),
                settings.auth.digest_password.as_str(),
                settings.auth.ntlm_username.as_str(),
                settings.auth.ntlm_password.as_str(),
                settings.auth.ntlm_domain.as_str(),
            ),
            ("digest-user", "", "ntlm-user", "", "CORP")
        );
        assert_eq!(
            rows(&settings.headers),
            [
                ("Authorization", "", true),
                ("X-Tag", "keep-me", true),
                ("X-Api-Key", "{{key}}", true),
            ]
        );
        assert_eq!(settings.proxy.password, "");
        assert_eq!(settings.proxy.username, "proxy-user");
        assert_eq!(settings.client_certificates[0].passphrase, "");
    }

    #[test]
    fn snapshot_credentials_are_blanked_and_references_kept() {
        use crate::domain::collection::SavedRequestSnapshot;
        let mut snapshot = SavedRequestSnapshot {
            digest_username: "digest-user".into(),
            digest_password: "digest-pass".into(),
            ntlm_username: "ntlm-user".into(),
            ntlm_password: "ntlm-pass".into(),
            ntlm_domain: "CORP".into(),
            ..SavedRequestSnapshot::default()
        };
        snapshot.oauth2_password = "{{oauth_password}}".into();
        strip_snapshot_secrets(&mut snapshot);
        assert_eq!(
            (
                snapshot.digest_username.as_str(),
                snapshot.digest_password.as_str(),
                snapshot.ntlm_username.as_str(),
                snapshot.ntlm_password.as_str(),
                snapshot.ntlm_domain.as_str(),
            ),
            ("digest-user", "", "ntlm-user", "", "CORP")
        );
        assert_eq!(snapshot.oauth2_password, "{{oauth_password}}");
    }

    #[test]
    fn a_source_keeps_only_header_values_that_name_a_variable() {
        let mut collection = ImportedCollection {
            collection: crate::domain::collection::Collection::new("c".into()),
            requests: Vec::new(),
            groups: Vec::new(),
        };
        collection.collection.source = Some(CollectionSource {
            url: "https://{{host}}/openapi.json".into(),
            format: "OpenAPI spec".into(),
            fetched_at: 0,
            etag: Some("\"v1\"".into()),
            last_modified: None,
            headers: vec![
                row("Authorization", "Bearer {{token}}", true),
                row("Private-Token", "glpat-123", true),
                row("X-Key", "{{key}}", true),
                row("X-Empty", "{{}}", true),
            ],
            operations: Default::default(),
            local_folder: None,
        });

        strip_collection_secrets(&mut collection);

        let source = collection.collection.source.unwrap();
        assert_eq!(
            rows(&source.headers),
            [
                ("Authorization", "Bearer {{token}}", true),
                ("Private-Token", "", true),
                ("X-Key", "{{key}}", true),
                ("X-Empty", "", true),
            ]
        );
        assert_eq!(source.url, "https://{{host}}/openapi.json");
    }

    #[test]
    fn credential_headers_and_cookie_rows_lose_their_values_in_place() {
        let mut request = SavedRequest::new_in("c".into(), "r".into());
        request.headers = vec![
            row("authorization", "Bearer t0k", true),
            row("X-Tag", "keep-me", true),
            row("Proxy-Authorization", "Basic eHk=", false),
            row("COOKIE", "sid=1", true),
            row("x-api-key", "k3y", true),
            row("Api-Key", "{{api_key}}", true),
            row("X-Auth-Token", "tok", true),
            row("X-Api-Key-Id", "not-a-secret-name", true),
            row("Private-Token", "glpat", true),
            row("Ocp-Apim-Subscription-Key", "azure", true),
            row("apikey", "kong", true),
            row("X-Access-Token", "tok", true),
            row("Content-Type", "application/json", true),
            row("Keep-Alive", "timeout=5", true),
            row("Idempotency-Key", "42", true),
        ];
        request.cookies = vec![row("session", "abc", true), row("csrf", "{{csrf}}", false)];
        request.params = vec![row("token", "in-a-param", true)];

        strip_secrets(&mut request);

        assert_eq!(
            rows(&request.headers),
            [
                ("authorization", "", true),
                ("X-Tag", "keep-me", true),
                ("Proxy-Authorization", "", false),
                ("COOKIE", "", true),
                ("x-api-key", "", true),
                ("Api-Key", "{{api_key}}", true),
                ("X-Auth-Token", "", true),
                ("X-Api-Key-Id", "not-a-secret-name", true),
                ("Private-Token", "", true),
                ("Ocp-Apim-Subscription-Key", "", true),
                ("apikey", "", true),
                ("X-Access-Token", "", true),
                ("Content-Type", "application/json", true),
                ("Keep-Alive", "timeout=5", true),
                ("Idempotency-Key", "42", true),
            ]
        );
        assert_eq!(
            rows(&request.cookies),
            [("session", "", true), ("csrf", "{{csrf}}", false)]
        );
        assert_eq!(rows(&request.params), [("token", "in-a-param", true)]);
    }

    #[test]
    fn a_password_in_the_url_is_blanked_and_the_user_kept() {
        let mut request = SavedRequest::new_in("c".into(), "r".into());
        for (url, stripped) in [
            ("https://me:pw@x.io/a?q=1", "https://me@x.io/a?q=1"),
            ("me:pw@x.io:8443/a", "me@x.io:8443/a"),
            (
                "https://{{user}}:{{pass}}@x.io",
                "https://{{user}}:{{pass}}@x.io",
            ),
            ("https://token@x.io", "https://token@x.io"),
            (
                "https://x.io:8443/a@b?u=me:pw@y",
                "https://x.io:8443/a@b?u=me:pw@y",
            ),
        ] {
            url.clone_into(&mut request.url);
            strip_secrets(&mut request);
            assert_eq!(request.url, stripped);
        }
    }

    #[test]
    fn credential_names_go_by_their_last_word() {
        for name in [
            "Authorization",
            "proxy-authorization",
            "Cookie",
            "X-Api-Key",
            "api_key",
            "apiKey",
            "X-Auth-Token",
            "access_token",
            "client_secret",
            "password",
            "sig",
        ] {
            assert!(is_credential_name(name), "{name}");
        }
        for name in [
            "Content-Type",
            "Keep-Alive",
            "Accept",
            "X-Api-Key-Id",
            "X-Request-Id",
            "X-Idempotency-Key",
            "Sec-WebSocket-Key",
            "page",
            "",
        ] {
            assert!(!is_credential_name(name), "{name}");
        }
    }

    #[test]
    fn a_printed_url_masks_its_password_and_credential_params() {
        assert_eq!(
            redact_url("https://me:pw@x.io/a?api_key=k1&page=2&token&q=a%20b&access%5Ftoken=t#top"),
            "https://me:***@x.io/a?api_key=***&page=2&token&q=a%20b&access%5Ftoken=***#top"
        );
        let plain = "https://x.io/a?page=2&key={{key}}";
        assert_eq!(redact_url(plain), plain);
    }

    #[test]
    fn secret_variables_are_blanked_across_the_collection_tree() {
        use crate::domain::collection::Collection;
        use crate::domain::environment::EnvVariable;
        use crate::domain::group::{ImportedCollection, ImportedGroup};

        let mut secret = EnvVariable::new("token".into(), "do-not-leak".into());
        secret.secret = true;
        let plain = EnvVariable::new("base".into(), "https://api.test".into());

        let mut collection = Collection::new("C".into());
        collection.variables = vec![secret.clone(), plain.clone()];
        collection.settings = Some(Box::new(CollectionSettings {
            response_vars: vec![secret.clone()],
            ..CollectionSettings::default()
        }));
        let mut request = SavedRequest::new_in(collection.id.clone(), "R".into());
        request.request_vars = vec![secret.clone()];
        let mut group = ImportedGroup {
            id: "g".into(),
            parent_id: collection.id.clone(),
            parent_is_collection: true,
            name: "G".into(),
            description: String::new(),
            sort_order: 0,
            requests: vec![request],
            groups: Vec::new(),
            variables: vec![secret.clone()],
            auth: None,
            tags: Vec::new(),
            scripts: Default::default(),
        };
        let mut child_req = SavedRequest::new_in(collection.id.clone(), "Child".into());
        child_req.request_vars = vec![secret.clone()];
        group.groups.push(ImportedGroup {
            id: "g2".into(),
            parent_id: "g".into(),
            parent_is_collection: false,
            name: "G2".into(),
            description: String::new(),
            sort_order: 0,
            requests: vec![child_req],
            groups: Vec::new(),
            variables: vec![secret.clone()],
            auth: None,
            tags: Vec::new(),
            scripts: Default::default(),
        });
        let mut ic = ImportedCollection {
            collection,
            requests: Vec::new(),
            groups: vec![group],
        };

        strip_collection_secrets(&mut ic);

        assert_eq!(ic.collection.variables[0].value, "");
        assert_eq!(ic.collection.variables[1].value, "https://api.test");
        assert_eq!(
            ic.collection.settings.as_ref().unwrap().response_vars[0].value,
            ""
        );
        let group = &ic.groups[0];
        assert_eq!(group.variables[0].value, "");
        assert_eq!(group.requests[0].request_vars[0].value, "");
        assert_eq!(group.groups[0].variables[0].value, "");
        assert_eq!(group.groups[0].requests[0].request_vars[0].value, "");
    }

    #[test]
    fn masks_mask_longest_first_and_ignore_empty_values() {
        assert_eq!(
            mask_secrets(
                "token=abc123 and abc",
                &["abc".into(), String::new(), "abc123".into()]
            ),
            "token=**** and ****"
        );
        assert_eq!(mask_secrets("plain", &[String::new()]), "plain");
    }
}
