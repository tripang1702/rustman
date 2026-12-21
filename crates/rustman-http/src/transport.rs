use std::time::Instant;

use reqwest::Client;
use rustman_core::domain::resolved::ResolvedRequest;
use rustman_core::domain::response::Redirect;
use rustman_core::run::{HttpTransport, Response, SendOptions, TransportError};

use crate::error::SendError;
use crate::oauth2::{TokenCache, ensure_oauth2_token};
use crate::request::Built;
use crate::{redirect, request, response};

/// [`HttpTransport`] over a reqwest [`Client`], whose cookie store, pool and
/// TLS settings every request shares.
#[derive(Debug, Clone)]
pub struct ReqwestTransport {
    client: Client,
    tokens: TokenCache,
    /// Fixed Unix time for `SigV4` signing, for deterministic tests; `None`
    /// uses the system clock.
    signing_time: Option<u64>,
}

impl ReqwestTransport {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            tokens: TokenCache::default(),
            signing_time: None,
        }
    }

    /// A transport sharing `tokens` with the app, so fetched OAuth 2.0 tokens
    /// outlive a single send.
    pub fn with_token_cache(client: Client, tokens: TokenCache) -> Self {
        Self {
            client,
            tokens,
            signing_time: None,
        }
    }

    /// A transport that signs AWS `SigV4` requests at `unix_seconds` instead of
    /// the system clock. For deterministic tests.
    pub fn with_signing_time(client: Client, unix_seconds: u64) -> Self {
        Self {
            client,
            tokens: TokenCache::default(),
            signing_time: Some(unix_seconds),
        }
    }

    /// The cache this transport shares.
    pub fn token_cache(&self) -> TokenCache {
        self.tokens.clone()
    }
}

impl HttpTransport for ReqwestTransport {
    async fn send(
        &self,
        request: ResolvedRequest<'_>,
        options: &SendOptions,
    ) -> Result<Response, TransportError> {
        exchange(
            &self.client,
            request,
            options,
            &self.tokens,
            self.signing_time,
        )
        .await
        .map_err(|e| TransportError::new(e.to_string()))
    }
}

/// Sends `request`, following redirects by hand (see [`redirect::follow`]),
/// all within one timeout.
async fn exchange(
    client: &Client,
    mut request: ResolvedRequest<'_>,
    options: &SendOptions,
    tokens: &TokenCache,
    signing_time: Option<u64>,
) -> Result<Response, SendError> {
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
        *next.timeout_mut() = Some(deadline.saturating_duration_since(Instant::now()));
        let response = client.execute(next).await.map_err(SendError::Transport)?;
        let followed = again
            .zip(redirect::target(&response))
            .filter(|_| options.follow_redirects);
        let Some((again, to)) = followed else {
            let mut out = response::read(response, options.body_limit).await?;
            out.redirects = redirects;
            return Ok(out);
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
