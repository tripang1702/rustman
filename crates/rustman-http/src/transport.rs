use std::collections::BTreeMap;
use std::time::Instant;

use base64::{Engine as _, engine::general_purpose};
use reqwest::header::{AUTHORIZATION, HeaderValue};
use reqwest::{Client, StatusCode};
use rustman_core::domain::headers::Headers;
use rustman_core::domain::model::Auth;
use rustman_core::domain::resolved::ResolvedRequest;
use rustman_core::domain::response::Redirect;
use rustman_core::run::{HttpTransport, Response, SendOptions, TransportError};
use tokio::sync::mpsc;

use crate::client::ClientPool;
use crate::error::SendError;
use crate::oauth2::{TokenCache, ensure_oauth2_token};
use crate::request::Built;
use crate::sse::SseEvent;
use crate::{digest, ntlm, redirect, request, response, sse};

/// How many 401-challenge exchanges one send may make. Digest needs one
/// retry and NTLM two, so this bounds loops a server could otherwise force.
const MAX_AUTH_ROUNDS: u8 = 8;

/// The 401-challenge auth state for one send.
enum ChallengeAuth {
    None,
    Digest {
        username: String,
        password: String,
        answered: bool,
    },
    Ntlm {
        username: String,
        password: String,
        domain: String,
        stage: NtlmStage,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NtlmStage {
    Probe,
    Type1Sent,
    Type3Sent,
}

/// What a 401 response leads to.
enum AuthStep {
    /// No retry: the caller keeps the cloned request for redirect handling.
    Pass(Option<reqwest::Request>),
    /// A retry carrying the challenge's `Authorization` header.
    Retry(reqwest::Request),
}

impl ChallengeAuth {
    fn from_auth(auth: &Auth<String>) -> Self {
        match auth {
            Auth::Digest { username, password } => Self::Digest {
                username: username.clone(),
                password: password.clone(),
                answered: false,
            },
            Auth::Ntlm {
                username,
                password,
                domain,
            } => Self::Ntlm {
                username: username.clone(),
                password: password.clone(),
                domain: domain.clone(),
                stage: NtlmStage::Probe,
            },
            _ => Self::None,
        }
    }

    fn is_active(&self) -> bool {
        !matches!(self, Self::None)
    }

    /// A redirect starts a new resource, whose server may challenge again.
    fn reset(&mut self) {
        match self {
            Self::Digest { answered, .. } => *answered = false,
            Self::Ntlm { stage, .. } => *stage = NtlmStage::Probe,
            Self::None => {}
        }
    }

    /// Answers a 401 response, advancing the handshake. `AuthStep::Pass`
    /// means the 401 is the final answer (no challenge for this scheme, or
    /// every challenge step was already tried).
    fn respond(
        &mut self,
        response: &reqwest::Response,
        again: Option<reqwest::Request>,
    ) -> Result<AuthStep, SendError> {
        match self {
            Self::None => Ok(AuthStep::Pass(again)),
            Self::Digest {
                username,
                password,
                answered,
            } => {
                if *answered {
                    return Ok(AuthStep::Pass(again));
                }
                let Some(challenge) =
                    digest::challenge(response.headers()).map_err(SendError::Digest)?
                else {
                    return Ok(AuthStep::Pass(again));
                };
                let Some(mut retry) = again else {
                    return Err(SendError::Digest(
                        "the server asked for Digest auth, but the request body is a stream that can't be resent"
                            .to_owned(),
                    ));
                };
                let url = retry.url();
                let mut uri = url.path().to_owned();
                if let Some(query) = url.query() {
                    uri.push('?');
                    uri.push_str(query);
                }
                // A reusable body's bytes are available when the challenge
                // picks `auth-int`.
                let body: Option<&[u8]> = retry.body().map_or(Some(&[]), |body| body.as_bytes());
                let cnonce = digest::new_cnonce();
                let header = digest::authorization(
                    &challenge,
                    username,
                    password,
                    retry.method().as_str(),
                    &uri,
                    body,
                    &cnonce,
                )
                .map_err(SendError::Digest)?;
                let value = HeaderValue::try_from(header)
                    .map_err(|_| SendError::HeaderValue("authorization".to_owned()))?;
                retry.headers_mut().insert(AUTHORIZATION, value);
                *answered = true;
                Ok(AuthStep::Retry(retry))
            }
            Self::Ntlm {
                username,
                password,
                domain,
                stage,
            } => {
                if *stage == NtlmStage::Type3Sent {
                    return Ok(AuthStep::Pass(again));
                }
                let offered = ntlm::challenge(response.headers()).map_err(SendError::Ntlm)?;
                let Some(offered) = offered else {
                    if *stage == NtlmStage::Probe {
                        return Ok(AuthStep::Pass(again));
                    }
                    return Err(SendError::Ntlm(
                        "the server didn't answer the NTLM Type 1 message with a Type 2 challenge"
                            .to_owned(),
                    ));
                };
                let Some(mut retry) = again else {
                    return Err(SendError::Ntlm(
                        "the server asked for NTLM auth, but the request body is a stream that can't be resent"
                            .to_owned(),
                    ));
                };
                let message = match (offered, *stage) {
                    (ntlm::Challenge::Negotiate, NtlmStage::Probe) => {
                        *stage = NtlmStage::Type1Sent;
                        ntlm::type1_message()
                    }
                    (ntlm::Challenge::Type2(bytes), NtlmStage::Probe | NtlmStage::Type1Sent) => {
                        let message = ntlm::type3_message(&bytes, username, password, domain)
                            .map_err(SendError::Ntlm)?;
                        *stage = NtlmStage::Type3Sent;
                        message
                    }
                    (ntlm::Challenge::Negotiate, NtlmStage::Type1Sent) => {
                        return Err(SendError::Ntlm(
                            "the server sent another NTLM negotiate challenge instead of a Type 2 challenge"
                                .to_owned(),
                        ));
                    }
                    (_, NtlmStage::Type3Sent) => return Ok(AuthStep::Pass(Some(retry))),
                };
                let header = format!("NTLM {}", general_purpose::STANDARD.encode(message));
                let value = HeaderValue::try_from(header)
                    .map_err(|_| SendError::HeaderValue("authorization".to_owned()))?;
                retry.headers_mut().insert(AUTHORIZATION, value);
                Ok(AuthStep::Retry(retry))
            }
        }
    }
}

#[derive(Debug, Clone)]
enum Clients {
    Fixed(Client),
    Pooled(ClientPool),
}

impl Clients {
    fn client_for(&self, options: &SendOptions) -> Result<Client, String> {
        match self {
            Self::Fixed(client) => Ok(client.clone()),
            Self::Pooled(pool) => {
                pool.client_for_with(&options.proxy, options.accept_invalid_certs)
            }
        }
    }
}

/// [`HttpTransport`] over reqwest [`Client`]s, whose cookie stores, pools and
/// TLS settings every request shares. A fixed client serves every request; a
/// pooled transport picks a client per [`SendOptions::proxy`] and
/// [`SendOptions::accept_invalid_certs`].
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
    /// request's effective proxy and certificate policy.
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
    let mut challenge = ChallengeAuth::from_auth(&request.auth);
    let Built {
        request: mut next,
        has_payload,
    } = request::build(client, request, options.encode_url, signing_time)?;
    let mut redirects = Vec::new();
    let mut auth_rounds = 0u8;
    loop {
        // A streamed body (a multipart upload) can't be sent twice, so its
        // redirect is returned rather than followed, and a 401 challenge that
        // needs a retry is reported as an error.
        let again = next.try_clone();
        let remaining = deadline.saturating_duration_since(Instant::now());
        let response = tokio::time::timeout(remaining, client.execute(next))
            .await
            .map_err(|_| SendError::Timeout)?
            .map_err(SendError::Transport)?;
        let again = if challenge.is_active()
            && response.status() == StatusCode::UNAUTHORIZED
            && auth_rounds < MAX_AUTH_ROUNDS
        {
            match challenge.respond(&response, again)? {
                AuthStep::Retry(retry) => {
                    // Drain the 401 body so NTLM's next step can reuse the
                    // same connection, which the handshake's server-side
                    // state needs.
                    drain(response, deadline).await;
                    next = retry;
                    auth_rounds += 1;
                    continue;
                }
                AuthStep::Pass(again) => again,
            }
        } else {
            again
        };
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
        challenge.reset();
    }
}

/// Reads a challenge response's body to the end, ignoring what it says, so
/// reqwest returns the connection to its pool for the retry.
async fn drain(response: reqwest::Response, deadline: Instant) {
    let remaining = deadline.saturating_duration_since(Instant::now());
    let _ = tokio::time::timeout(remaining, async move {
        let mut response = response;
        while let Ok(Some(_)) = response.chunk().await {}
    })
    .await;
}
