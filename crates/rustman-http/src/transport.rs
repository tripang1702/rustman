use std::collections::BTreeMap;
use std::time::Instant;

use reqwest::Client;
use rustman_core::domain::headers::Headers;
use rustman_core::domain::resolved::ResolvedRequest;
use rustman_core::domain::response::Redirect;
use rustman_core::run::{HttpTransport, Response, SendOptions, TransportError};
use tokio::sync::mpsc;

use crate::client::ClientPool;
use crate::error::SendError;
use crate::oauth2::{TokenCache, ensure_oauth2_token};
use crate::request::Built;
use crate::sse::SseEvent;
use crate::{redirect, request, response, sse};

#[derive(Debug, Clone)]
enum Clients {
    Fixed(Client),
    Pooled(ClientPool),
}

impl Clients {
    fn client_for(&self, options: &SendOptions) -> Result<Client, String> {
        match self {
            Self::Fixed(client) => Ok(client.clone()),
            Self::Pooled(pool) => pool.client_for(&options.proxy),
        }
    }
}

/// [`HttpTransport`] over reqwest [`Client`]s, whose cookie stores, pools and
/// TLS settings every request shares. A fixed client serves every request; a
/// pooled transport picks a client per [`SendOptions::proxy`].
#[derive(Debug, Clone)]
pub struct ReqwestTransport {
    clients: Clients,
    tokens: TokenCache,
    /// Fixed Unix time for `SigV4` signing, for deterministic tests; `None`
    /// uses the system clock.
    signing_time: Option<u64>,
}

/// What [`ReqwestTransport::open`] got back: a fully read response, or an
/// event stream whose headers arrived and whose events keep coming.
pub enum OpenedResponse {
    Response(Response),
    EventStream(SseStream),
}

/// An open `text/event-stream` response. Its headers are complete; its body
/// is read as events on `events`, which ends at EOF or after one `Err`.
pub struct SseStream {
    pub status: u16,
    pub reason: String,
    pub headers: Headers,
    pub redirects: Vec<Redirect>,
    pub events: mpsc::Receiver<Result<SseEvent, String>>,
}

impl ReqwestTransport {
    pub fn new(client: Client) -> Self {
        Self {
            clients: Clients::Fixed(client),
            tokens: TokenCache::default(),
            signing_time: None,
        }
    }

    /// A transport that picks its client from `pool` according to each
    /// request's effective proxy.
    pub fn pooled(pool: ClientPool) -> Self {
        Self {
            clients: Clients::Pooled(pool),
            tokens: TokenCache::default(),
            signing_time: None,
        }
    }

    /// A transport sharing `tokens` with the app, so fetched OAuth 2.0 tokens
    /// outlive a single send.
    pub fn with_token_cache(client: Client, tokens: TokenCache) -> Self {
        Self {
            clients: Clients::Fixed(client),
            tokens,
            signing_time: None,
        }
    }

    /// A pooled transport sharing `tokens` with the app.
    pub fn with_pool_and_token_cache(pool: ClientPool, tokens: TokenCache) -> Self {
        Self {
            clients: Clients::Pooled(pool),
            tokens,
            signing_time: None,
        }
    }

    /// A transport that signs AWS `SigV4` requests at `unix_seconds` instead of
    /// the system clock. For deterministic tests.
    pub fn with_signing_time(client: Client, unix_seconds: u64) -> Self {
        Self {
            clients: Clients::Fixed(client),
            tokens: TokenCache::default(),
            signing_time: Some(unix_seconds),
        }
    }

    /// The cache this transport shares.
    pub fn token_cache(&self) -> TokenCache {
        self.tokens.clone()
    }

    /// Like [`HttpTransport::send`], but a `text/event-stream` response keeps
    /// its body open and is returned as an [`OpenedResponse::EventStream`].
    /// The timeout covers the handshake, redirects and a normal body read,
    /// but ends once the stream's headers arrive.
    pub async fn open(
        &self,
        request: ResolvedRequest<'_>,
        options: &SendOptions,
    ) -> Result<OpenedResponse, TransportError> {
        let client = self
            .clients
            .client_for(options)
            .map_err(|e| TransportError::new(format!("Couldn't set up the HTTP client: {e}")))?;
        exchange(&client, request, options, &self.tokens, self.signing_time)
            .await
            .map_err(|e| TransportError::new(e.to_string()))
    }
}

impl HttpTransport for ReqwestTransport {
    async fn send(
        &self,
        request: ResolvedRequest<'_>,
        options: &SendOptions,
    ) -> Result<Response, TransportError> {
        let client = self
            .clients
            .client_for(options)
            .map_err(|e| TransportError::new(format!("Couldn't set up the HTTP client: {e}")))?;
        match exchange(&client, request, options, &self.tokens, self.signing_time).await {
            Ok(OpenedResponse::Response(response)) => Ok(response),
            Ok(OpenedResponse::EventStream(_)) => {
                Err(TransportError::new(SendError::EventStream.to_string()))
            }
            Err(e) => Err(TransportError::new(e.to_string())),
        }
    }

    fn oauth2_tokens(&self) -> BTreeMap<String, String> {
        self.tokens
            .named_access_tokens(rustman_core::time::now_millis())
    }
}

/// Sends `request`, following redirects by hand (see [`redirect::follow`]),
/// all within one timeout. A response whose `Content-Type` is
/// `text/event-stream` is handed off as an open stream before its body is
/// read, so the timeout doesn't cut the stream off.
async fn exchange(
    client: &Client,
    mut request: ResolvedRequest<'_>,
    options: &SendOptions,
    tokens: &TokenCache,
    signing_time: Option<u64>,
) -> Result<OpenedResponse, SendError> {
    let deadline = Instant::now() + options.timeout;
    ensure_oauth2_token(
        client,
        &mut request.auth,
        tokens,
        rustman_core::time::now_millis(),
    )
    .await
    .map_err(SendError::OAuth2)?;
    let Built {
        request: mut next,
        has_payload,
    } = request::build(client, request, options.encode_url, signing_time)?;
    let mut redirects = Vec::new();
    loop {
        // A streamed body (a multipart upload) can't be sent twice, so its
        // redirect is returned rather than followed.
        let again = next.try_clone();
        let remaining = deadline.saturating_duration_since(Instant::now());
        let response = tokio::time::timeout(remaining, client.execute(next))
            .await
            .map_err(|_| SendError::Timeout)?
            .map_err(SendError::Transport)?;
        let followed = again
            .zip(redirect::target(&response))
            .filter(|_| options.follow_redirects);
        let Some((again, to)) = followed else {
            let status = response.status();
            let reason = status.canonical_reason().unwrap_or_default().to_owned();
            let headers = response::headers(response.headers());
            if headers.is_event_stream() {
                return Ok(OpenedResponse::EventStream(SseStream {
                    status: status.as_u16(),
                    reason,
                    headers,
                    redirects,
                    events: sse::stream(response),
                }));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let mut out =
                tokio::time::timeout(remaining, response::read(response, options.body_limit))
                    .await
                    .map_err(|_| SendError::Timeout)??;
            out.redirects = redirects;
            return Ok(OpenedResponse::Response(out));
        };
        if redirects.len() >= options.max_redirects {
            return Err(SendError::TooManyRedirects(options.max_redirects));
        }
        redirects.push(Redirect {
            status: response.status().as_u16(),
            to: to.to_string(),
        });
        next = redirect::follow(again, response.status(), to, has_payload)?;
    }
}
