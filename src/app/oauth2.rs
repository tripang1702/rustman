//! OAuth 2.0 token fetching for the app's manual "Get Access Token" button
//! and the token-cache helpers shared by the request, collection and folder
//! auth forms.

use std::io;
use std::time::Duration;

use iced::Task;
use reqwest::Client;
use rustman_core::domain::collection::{CollectionAuth, SavedRequest};
use rustman_core::domain::model::{Auth, OAuth2Auth, OAuth2Token, Request};
use rustman_core::domain::request::OAuth2Grant;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::app::AppState;
use crate::message::{AppMsg, Message, OAuth2TokenTarget};
use crate::services::http::{
    authorization_code_url, exchange_authorization_code, fetch_oauth2_token, token_key,
};

/// The OAuth 2.0 auth of the active tab, with variables resolved.
pub(crate) fn resolved_tab_oauth2(state: &AppState, tab: &crate::state::tabs::RequestTabState) -> Option<OAuth2Auth<String>> {
    let model = tab.to_request();
    let scope = state.scope_for_tab(tab, state.active_env());
    extract_oauth2(model.resolve_in(&scope).auth)
}

/// A collection or folder auth with variables resolved in the scope it
/// applies to.
pub(crate) fn resolved_collection_oauth2(
    state: &AppState,
    collection_id: &str,
    group_id: Option<&str>,
    auth: &CollectionAuth,
) -> Option<OAuth2Auth<String>> {
    let mut request = Request::from(SavedRequest::new_in(collection_id.to_owned(), "OAuth 2.0".into()));
    request.auth = auth.to_auth_settings();
    request.group_id = group_id.map(ToOwned::to_owned).map(Into::into);
    let scope = state.scope_for(&request, state.active_env());
    extract_oauth2(request.resolve_in(&scope).auth)
}

fn extract_oauth2(auth: Auth<String>) -> Option<OAuth2Auth<String>> {
    match auth {
        Auth::OAuth2(auth) => Some(auth),
        _ => None,
    }
}

/// Fetches a token for `auth` and reports it back for `target`.
pub(crate) fn fetch_task(
    state: &AppState,
    auth: OAuth2Auth<String>,
    target: OAuth2TokenTarget,
) -> Task<Message> {
    let key = token_key(&auth);
    let (proxy, accept_invalid_certs) = match &target {
        OAuth2TokenTarget::Request(tab_id) => {
            let tab = state.tabs.tabs.iter().find(|tab| &tab.id == tab_id);
            let collection_id = tab.and_then(|tab| tab.collection_id()).map(str::to_owned);
            let collection_id = collection_id.as_deref();
            (
                state.proxy_for_collection(collection_id),
                state.accept_invalid_certs_for(
                    collection_id,
                    tab.and_then(|tab| tab.accept_invalid_certs),
                ),
            )
        }
        OAuth2TokenTarget::Collection(id) => (
            state.proxy_for_collection(Some(id)),
            state.collection_accept_invalid_certs(Some(id)),
        ),
        OAuth2TokenTarget::Folder(group_id) => {
            let collection_id = collection_of_group(state, group_id);
            (
                state.proxy_for_collection(collection_id.as_deref()),
                state.collection_accept_invalid_certs(collection_id.as_deref()),
            )
        }
    };
    let client = match state.http_for_with(&proxy, accept_invalid_certs) {
        Ok(client) => client,
        Err(error) => {
            return Task::done(Message::App(AppMsg::OAuth2TokenFetched {
                target,
                result: Err(format!("Couldn't set up the HTTP client: {error}")),
            }));
        }
    };
    let cache = state.token_cache.clone();
    let now = rustman_core::time::now_millis();
    let authorization_code = auth.grant == OAuth2Grant::AuthorizationCode;
    Task::perform(
        async move {
            let result = if authorization_code {
                authorization_code_flow(&client, &auth, now).await
            } else {
                fetch_oauth2_token(&client, &auth, now).await
            };
            if let Ok(token) = &result {
                cache.insert(key, token.clone());
            }
            result
        },
        move |result| {
            Message::App(AppMsg::OAuth2TokenFetched {
                target: target.clone(),
                result,
            })
        },
    )
}

const CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);
const CALLBACK_READ_TIMEOUT: Duration = Duration::from_secs(10);
const CALLBACK_MAX_REQUEST: usize = 16 * 1024;

struct CallbackServer {
    listener: TcpListener,
    redirect_uri: String,
    path: String,
}

async fn authorization_code_flow(
    client: &Client,
    auth: &OAuth2Auth<String>,
    now_ms: i64,
) -> Result<OAuth2Token, String> {
    authorization_code_flow_with(client, auth, now_ms, |url| {
        open::that_detached(url).map_err(|e| format!("Couldn't open the browser: {e}"))
    })
    .await
}

async fn authorization_code_flow_with(
    client: &Client,
    auth: &OAuth2Auth<String>,
    now_ms: i64,
    open: impl FnOnce(&str) -> Result<(), String>,
) -> Result<OAuth2Token, String> {
    if auth.access_token_url.trim().is_empty() {
        return Err("OAuth 2.0 access token URL is empty".to_owned());
    }
    let server = bind_callback_server(auth.redirect_uri.as_str()).await?;
    let state = uuid::Uuid::new_v4().to_string();
    let url = authorization_code_url(auth, &server.redirect_uri, &state)?;
    open(&url)?;
    let code = wait_for_callback(&server, &state).await?;
    exchange_authorization_code(client, auth, &code, &server.redirect_uri, now_ms).await
}

async fn bind_callback_server(configured: &str) -> Result<CallbackServer, String> {
    let configured = configured.trim();
    if configured.is_empty() {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|e| format!("Couldn't listen for the OAuth 2.0 callback: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("Couldn't read the OAuth 2.0 callback port: {e}"))?
            .port();
        return Ok(CallbackServer {
            listener,
            redirect_uri: format!("http://127.0.0.1:{port}/callback"),
            path: "/callback".to_owned(),
        });
    }
    let url = reqwest::Url::parse(configured)
        .map_err(|e| format!("Invalid OAuth 2.0 redirect URI: {e}"))?;
    if url.scheme() != "http" {
        return Err(
            "OAuth 2.0 redirect URI must be an http:// localhost address so Rustman can listen for the callback"
                .to_owned(),
        );
    }
    let bind_host = match url.host_str().unwrap_or_default() {
        "localhost" | "127.0.0.1" => "127.0.0.1",
        "::1" | "[::1]" => "::1",
        _ => {
            return Err(
                "OAuth 2.0 redirect URI must point to localhost, 127.0.0.1 or [::1] so Rustman can listen for the callback"
                    .to_owned(),
            );
        }
    };
    if url.query().is_some() || url.fragment().is_some() {
        return Err("OAuth 2.0 redirect URI can't have a query or fragment".to_owned());
    }
    let port = url.port_or_known_default().unwrap_or(80);
    let listener = TcpListener::bind((bind_host, port)).await.map_err(|e| {
        format!("Couldn't listen for the OAuth 2.0 callback on {bind_host}:{port}: {e}")
    })?;
    let path = if url.path().is_empty() {
        "/"
    } else {
        url.path()
    }
    .to_owned();
    Ok(CallbackServer {
        listener,
        redirect_uri: url.to_string(),
        path,
    })
}

async fn wait_for_callback(server: &CallbackServer, expected_state: &str) -> Result<String, String> {
    let deadline = tokio::time::Instant::now() + CALLBACK_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err("Timed out waiting for the OAuth 2.0 browser callback".to_owned());
        }
        let accept = tokio::time::timeout(remaining, server.listener.accept())
            .await
            .map_err(|_| "Timed out waiting for the OAuth 2.0 browser callback".to_owned())?;
        let (mut stream, _) =
            accept.map_err(|e| format!("OAuth 2.0 callback listener failed: {e}"))?;
        let read_timeout = remaining.min(CALLBACK_READ_TIMEOUT);
        let Ok(Ok(line)) = tokio::time::timeout(read_timeout, read_callback_line(&mut stream)).await
        else {
            continue;
        };
        let mut words = line.split_whitespace();
        if words.next() != Some("GET") {
            let _ = write_callback_page(
                &mut stream,
                "405 Method Not Allowed",
                "Method not allowed",
                "Open the authorization URL in a browser.",
            )
            .await;
            continue;
        }
        let Some(target) = words.next() else {
            continue;
        };
        let Ok(callback) = reqwest::Url::parse(&format!("http://localhost{target}")) else {
            let _ = write_callback_page(
                &mut stream,
                "400 Bad Request",
                "Bad callback",
                "The callback URL couldn't be read.",
            )
            .await;
            continue;
        };
        if callback.path() != server.path {
            let _ = write_callback_page(
                &mut stream,
                "404 Not Found",
                "Not found",
                "This isn't the OAuth callback path.",
            )
            .await;
            continue;
        }
        let mut error = None;
        let mut error_description = None;
        let mut state = None;
        let mut code = None;
        for (key, value) in callback.query_pairs() {
            match key.as_ref() {
                "error" => error = Some(value.into_owned()),
                "error_description" => error_description = Some(value.into_owned()),
                "state" => state = Some(value.into_owned()),
                "code" => code = Some(value.into_owned()),
                _ => {}
            }
        }
        if let Some(error) = error {
            let mut message = format!("OAuth 2.0 authorization failed: {error}");
            if let Some(description) = error_description.filter(|d| !d.is_empty()) {
                message.push_str(" (");
                message.push_str(&description);
                message.push(')');
            }
            let _ = write_callback_page(
                &mut stream,
                "400 Bad Request",
                "Authorization failed",
                &message,
            )
            .await;
            return Err(message);
        }
        if state.as_deref() != Some(expected_state) {
            let _ = write_callback_page(
                &mut stream,
                "400 Bad Request",
                "State check failed",
                "The OAuth 2.0 state didn't match this request. Return to Rustman and try again.",
            )
            .await;
            return Err("OAuth 2.0 callback state didn't match the request".to_owned());
        }
        let Some(code) = code.filter(|code| !code.is_empty()) else {
            let _ = write_callback_page(
                &mut stream,
                "400 Bad Request",
                "Missing code",
                "The OAuth 2.0 callback didn't include an authorization code.",
            )
            .await;
            return Err("OAuth 2.0 callback has no authorization code".to_owned());
        };
        let _ = write_callback_page(
            &mut stream,
            "200 OK",
            "Authorization complete",
            "You can close this browser tab and return to Rustman.",
        )
        .await;
        return Ok(code);
    }
}

async fn read_callback_line(stream: &mut tokio::net::TcpStream) -> io::Result<String> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 2048];
    loop {
        let n = stream.read(&mut buf).await?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "callback connection closed",
            ));
        }
        raw.extend_from_slice(&buf[..n]);
        if let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&raw[..end]);
            return Ok(head.lines().next().unwrap_or_default().to_owned());
        }
        if raw.len() > CALLBACK_MAX_REQUEST {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "callback request is too large",
            ));
        }
    }
}

async fn write_callback_page(
    stream: &mut tokio::net::TcpStream,
    status: &str,
    title: &str,
    message: &str,
) -> io::Result<()> {
    let title = escape_html(title);
    let message = escape_html(message);
    let body = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title></head><body><h1>{title}</h1><p>{message}</p></body></html>"
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Drops the cached token for a collection/folder auth, if it is OAuth 2.0.
pub(crate) fn forget_collection_token(
    state: &AppState,
    collection_id: &str,
    group_id: Option<&str>,
    auth: &CollectionAuth,
) {
    if let Some(resolved) = resolved_collection_oauth2(state, collection_id, group_id, auth) {
        state.token_cache.remove(&token_key(&resolved));
    }
}

/// Drops the active tab's cached OAuth 2.0 token, if it has one.
pub(crate) fn forget_tab_token(state: &AppState, tab: &crate::state::tabs::RequestTabState) {
    if let Some(resolved) = resolved_tab_oauth2(state, tab) {
        state.token_cache.remove(&token_key(&resolved));
    }
}

/// Focuses the key or value cell of a key-value row, cursor at the end.
pub(crate) fn focus_row(row_id: &str, field: crate::message::KvField) -> Task<Message> {
    let id = crate::ui::components::kv_table::input_id(row_id, field);
    iced::widget::operation::focus(id.clone()).chain(iced::widget::operation::move_cursor_to_end(id))
}

/// The id of the collection a folder belongs to, walking its parents.
pub(crate) fn collection_of_group(state: &AppState, group_id: &str) -> Option<String> {
    let mut current = group_id.to_owned();
    let mut seen = std::collections::HashSet::new();
    for _ in 0..=state.groups.len() {
        if !seen.insert(current.clone()) {
            return None;
        }
        let group = state.groups.iter().find(|g| g.id == current)?;
        if group.parent_is_collection {
            return Some(group.parent_id.clone());
        }
        current = group.parent_id.clone();
    }
    None
}

/// Applies a text-field edit from the OAuth 2.0 form to a collection/folder
/// auth.
pub(crate) fn apply_oauth2_field(
    auth: &mut CollectionAuth,
    field: crate::message::OAuth2Field,
    value: String,
) {
    use crate::message::OAuth2Field as F;
    match field {
        F::AuthorizationUrl => auth.oauth2_authorization_url = value,
        F::AccessTokenUrl => auth.oauth2_access_token_url = value,
        F::RefreshTokenUrl => auth.oauth2_refresh_token_url = value,
        F::ClientId => auth.oauth2_client_id = value,
        F::ClientSecret => auth.oauth2_client_secret = value,
        F::Scope => auth.oauth2_scope = value,
        F::Username => auth.oauth2_username = value,
        F::Password => auth.oauth2_password = value,
        F::RedirectUri => auth.oauth2_redirect_uri = value,
        F::TokenId => auth.oauth2_token_id = value,
        F::TokenPrefix => auth.oauth2_token_prefix = value,
        F::TokenParam => auth.oauth2_token_param = value,
        F::AccessToken => auth.oauth2_access_token = value,
        F::RefreshToken => auth.oauth2_refresh_token = value,
    }
}

/// Applies a text-field edit from the AWS SigV4 form to a collection/folder
/// auth.
pub(crate) fn apply_aws_v4_field(
    auth: &mut CollectionAuth,
    field: crate::message::AwsV4Field,
    value: String,
) {
    use crate::message::AwsV4Field as F;
    match field {
        F::AccessKeyId => auth.aws_access_key_id = value,
        F::SecretAccessKey => auth.aws_secret_access_key = value,
        F::SessionToken => auth.aws_session_token = value,
        F::Region => auth.aws_region = value,
        F::Service => auth.aws_service = value,
        F::ProfileName => auth.aws_profile_name = value,
    }
}

/// Clears the stored OAuth 2.0 token fields on a collection/folder auth.
pub(crate) fn clear_oauth2_token(auth: &mut CollectionAuth) {
    auth.oauth2_access_token.clear();
    auth.oauth2_refresh_token.clear();
    auth.oauth2_expires_at = 0;
}

/// Stores a fetched token's fields on a collection/folder auth.
pub(crate) fn store_oauth2_token(
    auth: &mut CollectionAuth,
    token: rustman_core::domain::model::OAuth2Token,
) {
    auth.oauth2_access_token = token.access_token;
    if !token.refresh_token.is_empty() {
        auth.oauth2_refresh_token = token.refresh_token;
    }
    auth.oauth2_expires_at = token.expires_at;
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io::{Read as _, Write as _};

    use super::*;
    use crate::domain::collection::Collection;
    use crate::domain::request::AuthType;
    use crate::message::{AppMsg, OAuth2TokenTarget};
    use rustman_core::domain::model::OAuth2Token;
    use rustman_core::store::Change;

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    fn code_auth(token_url: &str) -> OAuth2Auth<String> {
        OAuth2Auth {
            grant: OAuth2Grant::AuthorizationCode,
            authorization_url: "https://auth.example/authorize".into(),
            access_token_url: token_url.into(),
            refresh_token_url: String::new(),
            client_id: "client-id".into(),
            client_secret: "client-secret".into(),
            scope: "read write".into(),
            username: String::new(),
            password: String::new(),
            redirect_uri: String::new(),
            token_id: String::new(),
            placement: rustman_core::domain::request::TokenPlacement::Header,
            token_prefix: String::new(),
            token_param: String::new(),
            auto_fetch: true,
            auto_refresh: false,
            token: OAuth2Token::default(),
            extra_params: vec![("audience".into(), "storefront".into())],
        }
    }

    fn callback_params(auth_url: &str) -> BTreeMap<String, String> {
        reqwest::Url::parse(auth_url)
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect()
    }

    fn send_callback_query(
        redirect: reqwest::Url,
        query: String,
        tx: std::sync::mpsc::Sender<String>,
    ) {
        std::thread::spawn(move || {
            let mut stream = std::net::TcpStream::connect((
                redirect.host_str().unwrap(),
                redirect.port().unwrap(),
            ))
            .unwrap();
            let target = format!("{}?{query}", redirect.path());
            let request =
                format!("GET {target} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
            stream.write_all(request.as_bytes()).unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).unwrap();
            let _ = tx.send(response);
        });
    }

    fn send_callback(
        params: &BTreeMap<String, String>,
        code: &'static str,
        state_override: Option<&'static str>,
        tx: std::sync::mpsc::Sender<String>,
    ) {
        let redirect = reqwest::Url::parse(&params["redirect_uri"]).unwrap();
        let state = state_override.map_or_else(|| params["state"].clone(), str::to_owned);
        send_callback_query(redirect, format!("code={code}&state={state}"), tx);
    }

    fn token_server(body: &'static str) -> (String, std::thread::JoinHandle<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            let head_end = loop {
                let n = stream.read(&mut buf).unwrap();
                assert!(n > 0, "token request closed early");
                raw.extend_from_slice(&buf[..n]);
                if let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    break end + 4;
                }
            };
            let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
            let length = head
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|value| value.trim().parse::<usize>().unwrap())
                })
                .unwrap_or(0);
            while raw.len() < head_end + length {
                let n = stream.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..n]);
            }
            let head_end = head_end.min(raw.len());
            let end = (head_end + length).min(raw.len());
            let form = String::from_utf8_lossy(&raw[head_end..end]).into_owned();
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).unwrap();
            format!("{head}\n{form}")
        });
        (base, handle)
    }

    #[test]
    fn authorization_code_flow_opens_the_browser_catches_the_callback_and_exchanges_the_code() {
        let (token_base, server) = token_server(
            r#"{"access_token":"code-token","refresh_token":"code-refresh","expires_in":60}"#,
        );
        let auth = code_auth(&format!("{token_base}/token"));
        let client = Client::new();
        let (tx, rx) = std::sync::mpsc::channel();
        let token = runtime()
            .block_on(authorization_code_flow_with(
                &client,
                &auth,
                1_000_000,
                move |url| {
                    let params = callback_params(url);
                    assert_eq!(params["response_type"], "code");
                    assert_eq!(params["client_id"], "client-id");
                    assert_eq!(params["scope"], "read write");
                    assert!(
                        params["redirect_uri"].starts_with("http://127.0.0.1:"),
                        "{params:?}"
                    );
                    assert!(!params["state"].is_empty());
                    send_callback(&params, "auth-code", None, tx);
                    Ok(())
                },
            ))
            .unwrap();
        assert_eq!(token.access_token, "code-token");
        assert_eq!(token.refresh_token, "code-refresh");
        assert_eq!(token.expires_at, 1_000_000 + 60_000);
        let response = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        let call = server.join().unwrap();
        assert!(call.starts_with("POST /token "), "{call}");
        assert!(call.contains("grant_type=authorization_code"), "{call}");
        assert!(call.contains("code=auth-code"), "{call}");
        assert!(
            call.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A"),
            "{call}"
        );
        assert!(call.contains("client_id=client-id"), "{call}");
        assert!(call.contains("client_secret=client-secret"), "{call}");
        assert!(call.contains("audience=storefront"), "{call}");
    }

    #[test]
    fn authorization_code_flow_rejects_a_callback_with_the_wrong_state() {
        let auth = code_auth("http://127.0.0.1:1/token");
        let client = Client::new();
        let (tx, rx) = std::sync::mpsc::channel();
        let error = runtime()
            .block_on(authorization_code_flow_with(
                &client,
                &auth,
                0,
                move |url| {
                    let params = callback_params(url);
                    send_callback(&params, "auth-code", Some("wrong-state"), tx);
                    Ok(())
                },
            ))
            .unwrap_err();
        assert!(error.contains("state"), "{error}");
        let response = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(response.starts_with("HTTP/1.1 400 Bad Request"), "{response}");
    }

    #[test]
    fn authorization_code_flow_reports_a_provider_error_callback() {
        let auth = code_auth("http://127.0.0.1:1/token");
        let client = Client::new();
        let (tx, rx) = std::sync::mpsc::channel();
        let error = runtime()
            .block_on(authorization_code_flow_with(
                &client,
                &auth,
                0,
                move |url| {
                    let params = callback_params(url);
                    let redirect = reqwest::Url::parse(&params["redirect_uri"]).unwrap();
                    let query = format!(
                        "error=access_denied&error_description=User%20said%20no&state={}",
                        params["state"]
                    );
                    send_callback_query(redirect, query, tx);
                    Ok(())
                },
            ))
            .unwrap_err();
        assert!(error.contains("access_denied"), "{error}");
        assert!(error.contains("User said no"), "{error}");
        let response = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(response.starts_with("HTTP/1.1 400 Bad Request"), "{response}");
        assert!(response.contains("access_denied"), "{response}");
    }

    #[test]
    fn authorization_code_flow_requires_a_loopback_redirect_uri() {
        let mut auth = code_auth("http://127.0.0.1:1/token");
        auth.redirect_uri = "https://app.example/callback".into();
        let error = runtime()
            .block_on(authorization_code_flow_with(
                &Client::new(),
                &auth,
                0,
                |_| panic!("the browser must not open for an unusable redirect URI"),
            ))
            .unwrap_err();
        assert!(error.contains("localhost"), "{error}");
    }

    fn send_app(state: &mut AppState, msg: AppMsg) {
        let _ = crate::app::update::update(state, Message::App(msg));
    }

    #[test]
    fn a_fetched_token_lands_on_the_matching_tab_and_leaves_others_alone() {
        let dir = crate::test_support::TempDir::new("oauth2-tab-token");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let tab_id = state.tabs.active_tab().id.clone();
        send_app(
            &mut state,
            AppMsg::OAuth2TokenFetched {
                target: OAuth2TokenTarget::Request(tab_id.clone()),
                result: Ok(OAuth2Token {
                    access_token: "tab-token".into(),
                    refresh_token: "tab-refresh".into(),
                    expires_at: 42,
                }),
            },
        );
        {
            let tab = state.tabs.active_tab();
            assert_eq!(tab.oauth2_access_token, "tab-token");
            assert_eq!(tab.oauth2_refresh_token, "tab-refresh");
            assert_eq!(tab.oauth2_expires_at, 42);
            assert!(tab.modified);
        }
        assert_eq!(
            state.status_message.as_deref(),
            Some("OAuth 2.0 access token fetched")
        );

        send_app(
            &mut state,
            AppMsg::OAuth2TokenFetched {
                target: OAuth2TokenTarget::Request("other-tab".into()),
                result: Ok(OAuth2Token {
                    access_token: "wrong".into(),
                    refresh_token: "wrong".into(),
                    expires_at: 99,
                }),
            },
        );
        let tab = state.tabs.active_tab();
        assert_eq!(tab.oauth2_access_token, "tab-token");
        assert_eq!(tab.oauth2_expires_at, 42);

        send_app(
            &mut state,
            AppMsg::OAuth2TokenFetched {
                target: OAuth2TokenTarget::Request(tab_id),
                result: Err("token endpoint refused the client".into()),
            },
        );
        assert_eq!(
            state.status_message.as_deref(),
            Some("token endpoint refused the client")
        );
    }

    #[test]
    fn a_fetched_token_lands_on_the_open_collection_page_only() {
        let dir = crate::test_support::TempDir::new("oauth2-collection-token");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let collection = Collection::new("API".into());
        let id = collection.id.clone();
        state.write(vec![Change::PutCollection(collection.clone())]);
        state.collections.push(collection.clone());
        state.collection_page = Some(crate::state::collection_page::CollectionPageState::load(
            &collection,
        ));
        state
            .collection_page
            .as_mut()
            .unwrap()
            .draft
            .auth
            .auth_type = AuthType::OAuth2;

        send_app(
            &mut state,
            AppMsg::OAuth2TokenFetched {
                target: OAuth2TokenTarget::Collection(id.clone()),
                result: Ok(OAuth2Token {
                    access_token: "page-token".into(),
                    refresh_token: "".into(),
                    expires_at: 0,
                }),
            },
        );
        {
            let page = state.collection_page.as_ref().unwrap();
            assert_eq!(page.draft.auth.oauth2_access_token, "page-token");
            assert_eq!(page.draft.auth.oauth2_refresh_token, "");
            assert_eq!(page.draft.auth.oauth2_expires_at, 0);
            assert!(page.dirty);
        }
        send_app(
            &mut state,
            AppMsg::OAuth2TokenFetched {
                target: OAuth2TokenTarget::Collection("other-collection".into()),
                result: Ok(OAuth2Token {
                    access_token: "wrong".into(),
                    refresh_token: "wrong".into(),
                    expires_at: 99,
                }),
            },
        );
        let page = state.collection_page.as_ref().unwrap();
        assert_eq!(page.draft.auth.oauth2_access_token, "page-token");
        assert_eq!(page.draft.auth.oauth2_expires_at, 0);

        // A refresh response without a new refresh token keeps the old one.
        state.collection_page.as_mut().unwrap().draft.auth.oauth2_refresh_token = "keep-me".into();
        send_app(
            &mut state,
            AppMsg::OAuth2TokenFetched {
                target: OAuth2TokenTarget::Collection(id),
                result: Ok(OAuth2Token {
                    access_token: "second-token".into(),
                    refresh_token: "".into(),
                    expires_at: 7,
                }),
            },
        );
        let auth = &state.collection_page.as_ref().unwrap().draft.auth;
        assert_eq!(auth.oauth2_access_token, "second-token");
        assert_eq!(auth.oauth2_refresh_token, "keep-me");
        assert_eq!(auth.oauth2_expires_at, 7);
    }
}
