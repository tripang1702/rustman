//! OAuth 2.0 token requests and the in-memory token cache. Client
//! Credentials and Password grants are plain token POSTs; Authorization Code
//! builds the browser URL and exchanges the callback code for a token.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::Client;
use rustman_core::domain::model::{Auth, OAuth2Auth, OAuth2Token};
use rustman_core::domain::request::OAuth2Grant;
use serde_json::Value;

/// A fetched token is treated as expired this long before its stated expiry,
/// so a request doesn't go out with a token that expires on the way.
const EXPIRY_SKEW_MS: i64 = 30_000;

/// Tokens fetched during this process, shared by every send through the same
/// transport (or the app's shared cache). Keys come from [`token_key`].
#[derive(Debug, Clone, Default)]
pub struct TokenCache {
    inner: Arc<Mutex<HashMap<String, OAuth2Token>>>,
}

impl TokenCache {
    /// The cached token for `key`, if any.
    pub fn get(&self, key: &str) -> Option<OAuth2Token> {
        self.inner.lock().ok()?.get(key).cloned()
    }

    /// Stores `token` under `key`.
    pub fn insert(&self, key: String, token: OAuth2Token) {
        if let Ok(mut map) = self.inner.lock() {
            map.insert(key, token);
        }
    }

    /// Drops every cached token.
    pub fn clear(&self) {
        if let Ok(mut map) = self.inner.lock() {
            map.clear();
        }
    }

    /// Drops the cached token for `key`.
    pub fn remove(&self, key: &str) {
        if let Ok(mut map) = self.inner.lock() {
            map.remove(key);
        }
    }

    /// Fresh cached access tokens for configs with an explicit `token_id`,
    /// keyed by that id (without the cache key's `id:` prefix).
    pub fn named_access_tokens(&self, now_ms: i64) -> BTreeMap<String, String> {
        let Ok(map) = self.inner.lock() else {
            return BTreeMap::new();
        };
        map.iter()
            .filter_map(|(key, token)| {
                let id = key.strip_prefix("id:")?;
                token_is_fresh(token, now_ms).then(|| (id.to_owned(), token.access_token.clone()))
            })
            .collect()
    }
}

/// The cache key for an OAuth 2.0 configuration: `token_id` when given,
/// otherwise the token URL, client id, user and grant.
pub fn token_key<S: AsRef<str>>(auth: &OAuth2Auth<S>) -> String {
    let token_id = auth.token_id.as_ref().trim();
    if !token_id.is_empty() {
        format!("id:{token_id}")
    } else {
        format!(
            "{}|{}|{}|{}",
            auth.access_token_url.as_ref().trim(),
            auth.client_id.as_ref().trim(),
            auth.username.as_ref().trim(),
            auth.grant.as_str()
        )
    }
}

/// Whether `token` can be sent at `now_ms`: non-empty and not expired (or
/// with no stated expiry).
pub fn token_is_fresh(token: &OAuth2Token, now_ms: i64) -> bool {
    !token.access_token.is_empty()
        && (token.expires_at == 0 || token.expires_at > now_ms.saturating_add(EXPIRY_SKEW_MS))
}

/// The token endpoint as a form POST. Fetches a fresh token for the
/// configured grant (a refresh is done by [`ensure_oauth2_token`]).
pub async fn fetch_oauth2_token(
    client: &Client,
    auth: &OAuth2Auth<String>,
    now_ms: i64,
) -> Result<OAuth2Token, String> {
    let url = auth.access_token_url.trim();
    if url.is_empty() {
        return Err("OAuth 2.0 access token URL is empty".to_owned());
    }
    let mut form: Vec<(String, String)> = Vec::new();
    match auth.grant {
        OAuth2Grant::ClientCredentials => {
            push(&mut form, "grant_type", "client_credentials");
            push(&mut form, "client_id", &auth.client_id);
            push(&mut form, "client_secret", &auth.client_secret);
            push(&mut form, "scope", &auth.scope);
        }
        OAuth2Grant::Password => {
            push(&mut form, "grant_type", "password");
            push(&mut form, "username", &auth.username);
            push(&mut form, "password", &auth.password);
            push(&mut form, "client_id", &auth.client_id);
            push(&mut form, "client_secret", &auth.client_secret);
            push(&mut form, "scope", &auth.scope);
        }
        OAuth2Grant::AuthorizationCode => {
            return Err(
                "OAuth 2.0 Authorization Code needs the app's Get Access Token button to open the browser and catch the callback; paste a token or refresh one from the CLI"
                    .to_owned(),
            );
        }
    }
    push_extra_params(&mut form, &auth.extra_params);
    token_request(client, url, &form, now_ms).await
}

/// The authorization URL for the Authorization Code flow: the configured
/// authorization endpoint plus `response_type`, `client_id`, `redirect_uri`,
/// `scope` and `state` (when non-empty).
pub fn authorization_code_url(
    auth: &OAuth2Auth<String>,
    redirect_uri: &str,
    state: &str,
) -> Result<String, String> {
    let endpoint = auth.authorization_url.trim();
    if endpoint.is_empty() {
        return Err("OAuth 2.0 authorization URL is empty".to_owned());
    }
    if auth.client_id.trim().is_empty() {
        return Err("OAuth 2.0 client ID is empty".to_owned());
    }
    if redirect_uri.trim().is_empty() {
        return Err("OAuth 2.0 redirect URI is empty".to_owned());
    }
    let mut url = reqwest::Url::parse(endpoint)
        .map_err(|e| format!("Invalid OAuth 2.0 authorization URL: {e}"))?;
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("response_type", "code");
        query.append_pair("client_id", &auth.client_id);
        query.append_pair("redirect_uri", redirect_uri);
        if !auth.scope.is_empty() {
            query.append_pair("scope", &auth.scope);
        }
        if !state.is_empty() {
            query.append_pair("state", state);
        }
    }
    Ok(url.into())
}

/// Exchanges an Authorization Code callback's `code` for a token.
pub async fn exchange_authorization_code(
    client: &Client,
    auth: &OAuth2Auth<String>,
    code: &str,
    redirect_uri: &str,
    now_ms: i64,
) -> Result<OAuth2Token, String> {
    let url = auth.access_token_url.trim();
    if url.is_empty() {
        return Err("OAuth 2.0 access token URL is empty".to_owned());
    }
    if code.is_empty() {
        return Err("OAuth 2.0 authorization code is empty".to_owned());
    }
    let mut form: Vec<(String, String)> = Vec::new();
    push(&mut form, "grant_type", "authorization_code");
    push(&mut form, "code", code);
    push(&mut form, "redirect_uri", redirect_uri);
    push(&mut form, "client_id", &auth.client_id);
    push(&mut form, "client_secret", &auth.client_secret);
    push_extra_params(&mut form, &auth.extra_params);
    token_request(client, url, &form, now_ms).await
}

async fn refresh_oauth2_token(
    client: &Client,
    auth: &OAuth2Auth<String>,
    refresh_token: &str,
    now_ms: i64,
) -> Result<OAuth2Token, String> {
    let url = if auth.refresh_token_url.trim().is_empty() {
        auth.access_token_url.trim()
    } else {
        auth.refresh_token_url.trim()
    };
    if url.is_empty() {
        return Err("OAuth 2.0 refresh token URL is empty".to_owned());
    }
    let mut form: Vec<(String, String)> = Vec::new();
    push(&mut form, "grant_type", "refresh_token");
    push(&mut form, "refresh_token", refresh_token);
    push(&mut form, "client_id", &auth.client_id);
    push(&mut form, "client_secret", &auth.client_secret);
    push(&mut form, "scope", &auth.scope);
    push_extra_params(&mut form, &auth.extra_params);
    token_request(client, url, &form, now_ms).await
}

fn push(form: &mut Vec<(String, String)>, key: &str, value: &str) {
    if !value.is_empty() {
        form.push((key.to_owned(), value.to_owned()));
    }
}

fn push_extra_params(form: &mut Vec<(String, String)>, extra: &[(String, String)]) {
    for (key, value) in extra {
        let key = key.trim();
        if !key.is_empty() {
            push(form, key, value);
        }
    }
}

async fn token_request(
    client: &Client,
    url: &str,
    form: &[(String, String)],
    now_ms: i64,
) -> Result<OAuth2Token, String> {
    let response = client
        .post(url)
        .timeout(Duration::from_secs(30))
        .form(form)
        .send()
        .await
        .map_err(|e| format!("OAuth 2.0 token request failed: {e}"))?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if !status.is_success() {
        let mut message = format!("OAuth 2.0 token request failed with {status}");
        if let Some(error) = body.get("error").and_then(Value::as_str) {
            message.push_str(": ");
            message.push_str(error);
        }
        if let Some(description) = body.get("error_description").and_then(Value::as_str) {
            message.push_str(" (");
            message.push_str(description);
            message.push(')');
        }
        return Err(message);
    }
    let access_token = body
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| "OAuth 2.0 token response has no access_token".to_owned())?
        .to_owned();
    let refresh_token = body
        .get("refresh_token")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let expires_in = body.get("expires_in").and_then(|value| {
        value.as_u64().or_else(|| {
            value
                .as_str()
                .and_then(|text| text.trim().parse::<u64>().ok())
        })
    });
    let expires_at = match expires_in {
        Some(seconds) => {
            now_ms.saturating_add(i64::try_from(seconds.saturating_mul(1000)).unwrap_or(i64::MAX))
        }
        None => 0,
    };
    Ok(OAuth2Token {
        access_token,
        refresh_token,
        expires_at,
    })
}

/// Makes sure `auth`'s OAuth 2.0 token can be sent: uses a fresh token
/// already on the auth or in `cache`, refreshes an expired token when
/// `auto_refresh` is set and a refresh token exists, or fetches one for the
/// configured grant when `auto_fetch` is set. Returns whether the token was
/// changed.
pub async fn ensure_oauth2_token(
    client: &Client,
    auth: &mut Auth<String>,
    cache: &TokenCache,
    now_ms: i64,
) -> Result<bool, String> {
    let Auth::OAuth2(oauth) = auth else {
        return Ok(false);
    };
    let key = token_key(oauth);
    if token_is_fresh(&oauth.token, now_ms) {
        cache.insert(key, oauth.token.clone());
        return Ok(false);
    }
    if let Some(cached) = cache
        .get(&key)
        .filter(|token| token_is_fresh(token, now_ms))
    {
        oauth.token = cached;
        return Ok(true);
    }
    if oauth.auto_refresh && !oauth.token.refresh_token.is_empty() {
        let mut token =
            refresh_oauth2_token(client, oauth, &oauth.token.refresh_token, now_ms).await?;
        if token.refresh_token.is_empty() {
            token.refresh_token.clone_from(&oauth.token.refresh_token);
        }
        oauth.token = token.clone();
        cache.insert(key, token);
        return Ok(true);
    }
    if oauth.auto_fetch {
        let mut token = fetch_oauth2_token(client, oauth, now_ms).await?;
        if token.refresh_token.is_empty() {
            token.refresh_token.clone_from(&oauth.token.refresh_token);
        }
        oauth.token = token.clone();
        cache.insert(key, token);
        return Ok(true);
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oauth(token: &str, expires_at: i64) -> OAuth2Auth<String> {
        OAuth2Auth {
            grant: OAuth2Grant::ClientCredentials,
            authorization_url: String::new(),
            access_token_url: "https://x.io/token".into(),
            refresh_token_url: String::new(),
            client_id: "id".into(),
            client_secret: "secret".into(),
            scope: String::new(),
            username: String::new(),
            password: String::new(),
            redirect_uri: String::new(),
            token_id: "tok".into(),
            placement: rustman_core::domain::request::TokenPlacement::Header,
            token_prefix: String::new(),
            token_param: String::new(),
            auto_fetch: false,
            auto_refresh: false,
            token: OAuth2Token {
                access_token: token.into(),
                refresh_token: String::new(),
                expires_at,
            },
            extra_params: Vec::new(),
        }
    }

    #[test]
    fn freshness_honours_the_skew_and_missing_expiry() {
        assert!(token_is_fresh(&oauth("t", 0).token, 1_000_000));
        assert!(token_is_fresh(&oauth("t", 1_000_000).token, 900_000));
        assert!(!token_is_fresh(&oauth("t", 1_000_000).token, 980_000));
        assert!(!token_is_fresh(&oauth("", 0).token, 0));
    }

    #[test]
    fn cache_keys_prefer_the_token_id() {
        assert_eq!(token_key(&oauth("", 0)), "id:tok");
        let mut named = oauth("", 0);
        named.token_id.clear();
        assert!(token_key(&named).starts_with("https://x.io/token|id|"));
    }

    #[test]
    fn the_token_cache_inserts_removes_and_clears() {
        let cache = TokenCache::default();
        let token = oauth("t", 0).token;
        cache.insert("id:a".into(), token.clone());
        assert_eq!(cache.get("id:a"), Some(token.clone()));
        cache.remove("id:a");
        assert_eq!(cache.get("id:a"), None);
        cache.insert("id:b".into(), token);
        cache.clear();
        assert_eq!(cache.get("id:b"), None);
    }

    #[test]
    fn named_access_tokens_only_include_fresh_id_keyed_tokens() {
        let cache = TokenCache::default();
        cache.insert("id:a".into(), oauth("tok-a", 0).token);
        cache.insert("id:expired".into(), oauth("old", 1).token);
        cache.insert(
            "https://x.io/token|id|tok".into(),
            oauth("derived", 0).token,
        );
        assert_eq!(
            cache.named_access_tokens(1_000),
            BTreeMap::from([("a".to_owned(), "tok-a".to_owned())])
        );
    }

    #[test]
    fn authorization_code_url_appends_the_request_parameters() {
        let mut auth = oauth("", 0);
        auth.grant = OAuth2Grant::AuthorizationCode;
        auth.authorization_url = "https://auth.example/authorize?prompt=login".into();
        auth.client_id = "client id".into();
        auth.scope = "read write".into();
        let raw =
            authorization_code_url(&auth, "http://127.0.0.1:9000/callback", "abc123").unwrap();
        let url = reqwest::Url::parse(&raw).unwrap();
        let pairs: BTreeMap<String, String> = url.query_pairs().into_owned().collect();
        assert_eq!(url.scheme(), "https");
        assert_eq!(url.host_str(), Some("auth.example"));
        assert_eq!(url.path(), "/authorize");
        assert_eq!(
            pairs,
            BTreeMap::from([
                ("prompt".to_owned(), "login".to_owned()),
                ("response_type".to_owned(), "code".to_owned()),
                ("client_id".to_owned(), "client id".to_owned()),
                (
                    "redirect_uri".to_owned(),
                    "http://127.0.0.1:9000/callback".to_owned()
                ),
                ("scope".to_owned(), "read write".to_owned()),
                ("state".to_owned(), "abc123".to_owned()),
            ])
        );

        auth.authorization_url.clear();
        assert!(authorization_code_url(&auth, "http://127.0.0.1:9000/callback", "s").is_err());
        auth.authorization_url = "https://auth.example/authorize".into();
        auth.client_id.clear();
        assert!(authorization_code_url(&auth, "http://127.0.0.1:9000/callback", "s").is_err());
    }

    #[tokio::test]
    async fn authorization_code_is_refused_without_the_browser_flow() {
        let mut auth = oauth("", 0);
        auth.grant = OAuth2Grant::AuthorizationCode;
        let error = fetch_oauth2_token(&Client::new(), &auth, 0)
            .await
            .unwrap_err();
        assert!(error.contains("Authorization Code"), "{error}");
        assert!(error.contains("Get Access Token"), "{error}");
    }
}
