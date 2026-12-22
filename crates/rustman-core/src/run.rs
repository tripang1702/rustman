//! Sending a resolved request through a transport, and what comes back.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::error::Error;
use std::fmt;
use std::string::FromUtf8Error;
use std::time::{Duration, Instant};

use crate::domain::environment::AppEnvironment;
use crate::domain::headers::Headers;
use crate::domain::model::{Request, Scripts};
use crate::domain::proxy::ResolvedProxy;
use crate::domain::resolved::ResolvedRequest;
use crate::domain::response::{HttpResponse, Redirect};
use crate::script::{
    ScopedScripts, ScriptChain, ScriptHost, ScriptsOutcome, prepare_chain, run_response_chain,
    with_env,
};
use crate::vars::VariableScope;

/// Redirects followed before giving up, when a request doesn't set a limit.
pub const DEFAULT_MAX_REDIRECTS: usize = 10;

/// How a request is sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendOptions {
    /// For the whole exchange, from connecting to the body's last byte.
    pub timeout: Duration,
    /// Bodies are read up to this many decoded bytes. Reading stops there
    /// rather than buffering a body of any size: a small gzip bomb
    /// decompresses to gigabytes.
    pub body_limit: usize,
    /// Whether redirects are followed at all; a 3xx is returned as-is when
    /// not.
    pub follow_redirects: bool,
    /// Redirects followed before giving up.
    pub max_redirects: usize,
    /// Percent-encode the URL before sending (Bruno's `encodeUrl`).
    pub encode_url: bool,
    /// Which proxy this request goes through, after collection and global
    /// settings have been resolved.
    pub proxy: ResolvedProxy,
    /// TLS certificate policy override, after request and collection settings
    /// have been resolved; `None` uses the transport's global TLS settings.
    pub accept_invalid_certs: Option<bool>,
}

impl Default for SendOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(30),
            body_limit: 10_000_000,
            follow_redirects: true,
            max_redirects: DEFAULT_MAX_REDIRECTS,
            encode_url: false,
            proxy: ResolvedProxy::System,
            accept_invalid_certs: None,
        }
    }
}

/// The settings a request is sent with: `base`'s defaults, with the request's
/// own timeout, redirect and encoding settings on top. The one rule the app
/// and the CLI both send through.
pub fn request_options(base: SendOptions, request: &Request) -> SendOptions {
    SendOptions {
        timeout: request
            .timeout_ms
            .map_or(base.timeout, Duration::from_millis),
        follow_redirects: request.follow_redirects.unwrap_or(base.follow_redirects),
        max_redirects: request.max_redirects.unwrap_or(base.max_redirects),
        encode_url: request.encode_url.unwrap_or(base.encode_url),
        accept_invalid_certs: request.accept_invalid_certs.or(base.accept_invalid_certs),
        ..base
    }
}

/// A response as it was received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    /// The status code's standard reason phrase; empty for unknown codes.
    pub reason: String,
    /// The headers on the wire, `Content-Encoding` and `Content-Length`
    /// included even though `body` is decoded.
    pub headers: Headers,
    /// The decoded body, at most [`SendOptions::body_limit`] bytes of it.
    pub body: Vec<u8>,
    /// The body went past the limit, so `body` holds only its start.
    pub truncated: bool,
    pub size: BodySize,
    /// The redirects followed to get here, in order.
    pub redirects: Vec<Redirect>,
}

/// Body bytes read, as sent and once decoded. A truncated body counts only
/// what was read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BodySize {
    pub wire: usize,
    pub decoded: usize,
}

/// Why no response came back, worded for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportError(String);

impl TransportError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for TransportError {}

/// Something that sends a resolved request and reads back its response.
pub trait HttpTransport {
    fn send(
        &self,
        request: ResolvedRequest<'_>,
        options: &SendOptions,
    ) -> impl Future<Output = Result<Response, TransportError>> + Send;

    /// Fresh OAuth 2.0 access tokens this transport has cached, keyed by
    /// their configured `token_id`, for `{{$oauth2.<id>.access_token}}`.
    fn oauth2_tokens(&self) -> BTreeMap<String, String> {
        BTreeMap::new()
    }
}

/// A monotonic clock.
pub trait Clock {
    /// Time since a fixed origin; only differences between readings mean
    /// anything.
    fn now(&self) -> Duration;
}

/// The system's monotonic clock.
#[derive(Debug, Clone, Copy)]
pub struct SystemClock {
    origin: Instant,
}

impl Default for SystemClock {
    fn default() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.origin.elapsed()
    }
}

/// A request that was sent: what came back, and how long it took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Execution {
    pub duration: Duration,
    pub outcome: Result<Response, TransportError>,
}

/// Sends requests through a transport with fixed options, timing each.
#[derive(Debug, Clone)]
pub struct Runner<T, C = SystemClock> {
    transport: T,
    clock: C,
    options: SendOptions,
}

impl<T: HttpTransport> Runner<T> {
    pub fn new(transport: T, options: SendOptions) -> Self {
        Self::with_clock(transport, SystemClock::default(), options)
    }
}

impl<T: HttpTransport, C: Clock> Runner<T, C> {
    pub fn with_clock(transport: T, clock: C, options: SendOptions) -> Self {
        Self {
            transport,
            clock,
            options,
        }
    }

    /// Sends `request` with this runner's options.
    pub async fn execute(&self, request: ResolvedRequest<'_>) -> Execution {
        self.execute_with(request, self.options.clone()).await
    }

    /// Sends `request` with `options` instead of this runner's own: the
    /// per-request timeout, redirects and URL encoding of a runner shared
    /// across many requests.
    pub async fn execute_with(
        &self,
        request: ResolvedRequest<'_>,
        options: SendOptions,
    ) -> Execution {
        let start = self.clock.now();
        let outcome = self.transport.send(request, &options).await;
        Execution {
            duration: self.clock.now().saturating_sub(start),
            outcome,
        }
    }

    /// The options `request` is sent with: this runner's defaults, with the
    /// request's own timeout, redirect and encoding settings on top.
    pub fn options_for(&self, request: &Request) -> SendOptions {
        request_options(self.options.clone(), request)
    }

    /// The OAuth 2.0 tokens cached by the transport, keyed by `token_id`.
    pub fn oauth2_tokens(&self) -> BTreeMap<String, String> {
        self.transport.oauth2_tokens()
    }

    /// Runs `request` the whole way: the pre-request scripts (`global`'s,
    /// then the request's), the send with what they changed and the
    /// environment as they left it, then the test scripts against the
    /// response, a failed one included.
    pub async fn run(
        &self,
        host: &impl ScriptHost,
        global: &Scripts,
        request: Request,
        env: Option<&mut AppEnvironment>,
    ) -> Run {
        self.run_in(host, global, request, &VariableScope::empty(), env)
            .await
    }

    /// [`Runner::run`] with every variable scope the request resolves
    /// against: `scope` carries the layers in precedence order (see
    /// [`VariableScope::for_request`]), environment layers included, and
    /// `env` is the environment `set_env` writes to and whose rows replace
    /// the top environment layer of `scope`.
    pub async fn run_in(
        &self,
        host: &impl ScriptHost,
        global: &Scripts,
        request: Request,
        scope: &VariableScope,
        env: Option<&mut AppEnvironment>,
    ) -> Run {
        self.run_with_collection_in(
            host,
            global,
            CollectionScripts::default(),
            request,
            scope,
            env,
        )
        .await
    }

    /// [`Runner::run_in`] with the collection's scripts: its pre-request
    /// script runs after the global pre-request script and before the
    /// request's own, and its post-response script and tests run after the
    /// global test script, ordered by the chain's flow and folders.
    pub async fn run_with_collection_in(
        &self,
        host: &impl ScriptHost,
        global: &Scripts,
        collection: CollectionScripts<'_>,
        mut request: Request,
        scope: &VariableScope,
        mut env: Option<&mut AppEnvironment>,
    ) -> Run {
        let ScopedScripts {
            outcome: pre_request,
            scope,
        } = prepare_chain(
            host,
            &global.pre_request,
            &collection.chain,
            &mut request,
            scope,
            env.as_deref_mut(),
        );
        let (url, accepts_events) = {
            let sent = request.resolve_in(&with_env(&scope, env.as_deref()));
            (sent.full_url(), sent.headers.accepts_event_stream())
        };
        if pre_request.error.is_some() {
            return Run {
                request,
                url,
                pre_request,
                response: None,
                tests: ScriptsOutcome::default(),
                skipped: None,
            };
        }
        if pre_request.skip_request {
            return Run {
                request,
                url,
                pre_request,
                response: None,
                tests: ScriptsOutcome::default(),
                skipped: Some(SkipReason::Script),
            };
        }
        if accepts_events {
            return Run {
                request,
                url,
                pre_request,
                response: None,
                tests: ScriptsOutcome::default(),
                skipped: Some(SkipReason::EventStream),
            };
        }
        let mut options = self.options_for(&request);
        if let Some(proxy) = collection.proxy {
            options.proxy = proxy.clone();
        }
        // Request setting wins over the collection's, which wins over the
        // runner/transport default.
        options.accept_invalid_certs = request
            .accept_invalid_certs
            .or(collection.accept_invalid_certs)
            .or(self.options.accept_invalid_certs);
        let sent = request.resolve_in(&with_env(&scope, env.as_deref()));
        let response = HttpResponse::from(self.execute_with(sent, options).await);
        let tests = run_response_chain(
            host,
            &global.test,
            &collection.chain,
            &request,
            &response,
            &scope,
            env,
        )
        .outcome;
        Run {
            request,
            url,
            pre_request,
            response: Some(response),
            tests,
            skipped: None,
        }
    }
}

/// The collection-level scripts a request runs around it, the proxy it
/// resolves to when the collection overrides the app-wide setting, and its
/// TLS certificate policy override.
#[derive(Debug, Clone, Copy, Default)]
pub struct CollectionScripts<'a> {
    pub chain: ScriptChain<'a>,
    pub proxy: Option<&'a ResolvedProxy>,
    pub accept_invalid_certs: Option<bool>,
}

/// Why a collection run didn't send a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// The request accepts `text/event-stream`, so it was skipped instead of
    /// sent: an SSE response stays open and has no end to wait for.
    EventStream,
    /// A pre-request script called `skip_request()`.
    Script,
}

impl SkipReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::EventStream => "SSE",
            Self::Script => "script",
        }
    }
}

/// A request run with its scripts.
#[derive(Debug, Clone)]
pub struct Run {
    /// The request as sent, with the pre-request scripts' changes.
    pub request: Request,
    /// Where it went, query included, with the environment as the
    /// pre-request scripts left it, before the test scripts change it.
    pub url: String,
    pub pre_request: ScriptsOutcome,
    /// `None` when a pre-request script failed, so nothing was sent.
    pub response: Option<HttpResponse>,
    pub tests: ScriptsOutcome,
    /// Why the request was skipped instead of sent, if it was.
    pub skipped: Option<SkipReason>,
}

impl From<Execution> for HttpResponse {
    /// A failure carries only its `error`. A body that isn't UTF-8 is kept as
    /// bytes, unless it was truncated: a partial binary can't be previewed.
    fn from(execution: Execution) -> Self {
        let response = match execution.outcome {
            Ok(response) => response,
            Err(TransportError(message)) => {
                return Self {
                    error: Some(message),
                    ..Self::default()
                };
            }
        };
        let mut out = Self {
            status: response.status,
            status_text: response.reason,
            headers: joined(response.headers),
            body_size: response.size.decoded,
            wire_size: Some(u64::try_from(response.size.wire).unwrap_or(u64::MAX)),
            body_stored: response.truncated,
            duration_ms: u64::try_from(execution.duration.as_millis()).unwrap_or(u64::MAX),
            redirects: response.redirects,
            ..Self::default()
        };
        match decode_text(response.body, response.truncated) {
            Ok(text) => out.body = text,
            Err(bytes) => {
                out.is_binary = true;
                out.binary_data = (!response.truncated).then_some(bytes);
            }
        }
        out
    }
}

/// Header values by name, repeats joined with `\n`.
fn joined(headers: Headers) -> HashMap<String, String> {
    let mut out: HashMap<String, String> = HashMap::with_capacity(headers.len());
    for (name, value) in headers {
        match out.entry(name) {
            Entry::Occupied(mut joined) => {
                let joined = joined.get_mut();
                joined.push('\n');
                joined.push_str(&value);
            }
            Entry::Vacant(slot) => {
                slot.insert(value);
            }
        }
    }
    out
}

/// The body as text, or its bytes when it isn't UTF-8. A truncated body may
/// end mid-character; that partial character is dropped rather than making
/// the whole body binary.
fn decode_text(body: Vec<u8>, truncated: bool) -> Result<String, Vec<u8>> {
    match String::from_utf8(body) {
        Ok(text) => Ok(text),
        Err(e) if truncated && e.utf8_error().error_len().is_none() => {
            let valid = e.utf8_error().valid_up_to();
            let mut bytes = e.into_bytes();
            bytes.truncate(valid);
            String::from_utf8(bytes).map_err(FromUtf8Error::into_bytes)
        }
        Err(e) => Err(e.into_bytes()),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::future::ready;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    use super::*;
    use std::sync::Mutex;

    use crate::domain::collection::SavedRequest;
    use crate::domain::headers::Headers;
    use crate::script::tests::{FakeHost, env, set_env, set_header};
    use crate::script::{Effect, TestResult};

    /// Answers every request with `reply`, remembering the options it was sent with.
    struct OptionsSpy {
        seen: Mutex<Vec<SendOptions>>,
    }

    impl HttpTransport for OptionsSpy {
        fn send(
            &self,
            _: ResolvedRequest<'_>,
            options: &SendOptions,
        ) -> impl Future<Output = Result<Response, TransportError>> + Send {
            self.seen.lock().unwrap().push(options.clone());
            ready(Ok(Response {
                status: 200,
                reason: "OK".to_owned(),
                headers: Headers::default(),
                body: Vec::new(),
                truncated: false,
                size: BodySize::default(),
                redirects: Vec::new(),
            }))
        }
    }

    #[test]
    fn a_run_sends_with_the_request_s_own_timeout_redirects_and_encoding() {
        let spy = OptionsSpy {
            seen: Mutex::new(Vec::new()),
        };
        let runner = Runner::new(spy, SendOptions::default());
        let mut request: Request = SavedRequest::new_in("c".into(), "r".into()).into();
        request.url = "x.io/a".into();
        request.timeout_ms = Some(7_000);
        request.follow_redirects = Some(false);
        request.max_redirects = Some(3);
        request.encode_url = Some(true);
        request.accept_invalid_certs = Some(true);

        let run = block_on(runner.run(&FakeHost::default(), &Scripts::default(), request, None));

        assert!(run.response.is_some());
        let seen = runner.transport.seen.lock().unwrap();
        assert_eq!(
            *seen,
            [SendOptions {
                timeout: Duration::from_millis(7_000),
                follow_redirects: false,
                max_redirects: 3,
                encode_url: true,
                accept_invalid_certs: Some(true),
                ..SendOptions::default()
            }]
        );
    }

    #[test]
    fn a_collection_certificate_policy_resolves_request_then_collection_then_default() {
        fn resolve(
            request_policy: Option<bool>,
            collection: Option<bool>,
            base: Option<bool>,
        ) -> Option<bool> {
            let spy = OptionsSpy {
                seen: Mutex::new(Vec::new()),
            };
            let runner = Runner::new(
                spy,
                SendOptions {
                    accept_invalid_certs: base,
                    ..SendOptions::default()
                },
            );
            let mut request: Request = SavedRequest::new_in("c".into(), "r".into()).into();
            request.url = "x.io/a".into();
            request.accept_invalid_certs = request_policy;
            block_on(runner.run_with_collection_in(
                &FakeHost::default(),
                &Scripts::default(),
                CollectionScripts {
                    accept_invalid_certs: collection,
                    ..CollectionScripts::default()
                },
                request,
                &VariableScope::empty(),
                None,
            ));
            runner.transport.seen.lock().unwrap()[0].accept_invalid_certs
        }

        assert_eq!(resolve(None, None, None), None);
        assert_eq!(resolve(None, None, Some(true)), Some(true));
        assert_eq!(resolve(None, Some(false), Some(true)), Some(false));
        assert_eq!(resolve(Some(true), Some(false), Some(false)), Some(true));
        assert_eq!(resolve(Some(false), Some(true), Some(true)), Some(false));
    }

    #[test]
    fn a_collection_proxy_overrides_the_runner_s_proxy() {
        let spy = OptionsSpy {
            seen: Mutex::new(Vec::new()),
        };
        let runner = Runner::new(spy, SendOptions::default());
        let proxy = ResolvedProxy::Off;
        let mut request: Request = SavedRequest::new_in("c".into(), "r".into()).into();
        request.url = "x.io/a".into();
        block_on(runner.run_with_collection_in(
            &FakeHost::default(),
            &Scripts::default(),
            CollectionScripts {
                proxy: Some(&proxy),
                ..CollectionScripts::default()
            },
            request,
            &VariableScope::empty(),
            None,
        ));
        assert_eq!(runner.transport.seen.lock().unwrap()[0].proxy, proxy);
    }

    #[test]
    fn a_run_without_request_settings_uses_the_runner_s() {
        let spy = OptionsSpy {
            seen: Mutex::new(Vec::new()),
        };
        let base = SendOptions {
            timeout: Duration::from_secs(45),
            ..SendOptions::default()
        };
        let runner = Runner::new(spy, base.clone());
        let mut request: Request = SavedRequest::new_in("c".into(), "r".into()).into();
        request.url = "x.io/a".into();
        block_on(runner.run(&FakeHost::default(), &Scripts::default(), request, None));
        assert_eq!(*runner.transport.seen.lock().unwrap(), [base]);
    }

    /// Drives a future that never waits on I/O.
    fn block_on<F: Future>(future: F) -> F::Output {
        let mut future = pin!(future);
        let mut cx = Context::from_waker(Waker::noop());
        loop {
            if let Poll::Ready(out) = future.as_mut().poll(&mut cx) {
                return out;
            }
        }
    }

    /// Answers every request with `reply`, remembering the URLs it was sent.
    struct Fake {
        reply: Result<Response, TransportError>,
        sent: RefCell<Vec<String>>,
    }

    impl HttpTransport for Fake {
        fn send(
            &self,
            request: ResolvedRequest<'_>,
            _: &SendOptions,
        ) -> impl Future<Output = Result<Response, TransportError>> + Send {
            self.sent.borrow_mut().push(request.full_url());
            ready(self.reply.clone())
        }
    }

    /// Moves on by `step` each time it is read.
    struct Ticking {
        at: Cell<Duration>,
        step: Duration,
    }

    impl Clock for Ticking {
        fn now(&self) -> Duration {
            let now = self.at.get();
            self.at.set(now + self.step);
            now
        }
    }

    fn response(body: &[u8], truncated: bool) -> Response {
        Response {
            status: 200,
            reason: "OK".to_owned(),
            headers: [
                ("content-type", "text/plain"),
                ("set-cookie", "a=1"),
                ("set-cookie", "b=2"),
            ]
            .into_iter()
            .collect(),
            body: body.to_vec(),
            truncated,
            size: BodySize {
                wire: 3,
                decoded: body.len(),
            },
            redirects: Vec::new(),
        }
    }

    fn converted(body: &[u8], truncated: bool) -> HttpResponse {
        HttpResponse::from(Execution {
            duration: Duration::from_millis(12),
            outcome: Ok(response(body, truncated)),
        })
    }

    #[test]
    fn a_run_sends_the_resolved_request_and_times_it() {
        let runner = Runner::with_clock(
            Fake {
                reply: Ok(response(b"hi", false)),
                sent: RefCell::default(),
            },
            Ticking {
                at: Cell::new(Duration::from_secs(5)),
                step: Duration::from_millis(250),
            },
            SendOptions::default(),
        );
        let mut request = SavedRequest::new_in("c".into(), "r".into());
        request.url = "x.io/a".into();

        let execution = block_on(runner.execute(request.resolve(None)));

        assert_eq!(execution.duration, Duration::from_millis(250));
        assert_eq!(execution.outcome, Ok(response(b"hi", false)));
        assert_eq!(*runner.transport.sent.borrow(), ["https://x.io/a"]);
    }

    #[test]
    fn a_response_converts_with_its_headers_joined() {
        let out = converted(b"hello", false);
        assert_eq!((out.status, out.status_text.as_str()), (200, "OK"));
        assert_eq!(out.body, "hello");
        assert_eq!((out.body_size, out.wire_size), (5, Some(3)));
        assert_eq!(out.duration_ms, 12);
        assert_eq!(out.headers["set-cookie"], "a=1\nb=2");
        assert_eq!(out.headers["content-type"], "text/plain");
        assert!(!out.body_stored && !out.is_binary);
    }

    #[test]
    fn a_cut_inside_a_character_keeps_the_body_text() {
        let out = converted(&"€€".as_bytes()[..5], true);
        assert!(!out.is_binary && out.body_stored);
        assert_eq!(out.body, "€");
    }

    #[test]
    fn binary_bodies_keep_their_bytes_unless_cut() {
        let out = converted(&[0xff, 0x00, 0x01], false);
        assert!(out.is_binary);
        assert_eq!(out.binary_data.as_deref(), Some(&[0xff, 0x00, 0x01][..]));

        let cut = converted(&[0xff; 8], true);
        assert!(cut.is_binary && cut.body_stored);
        assert_eq!(cut.binary_data, None);
    }

    #[test]
    fn a_failure_carries_only_its_message() {
        let out = HttpResponse::from(Execution {
            duration: Duration::from_millis(40),
            outcome: Err(TransportError::new("Connection failed: refused")),
        });
        assert_eq!(out.error.as_deref(), Some("Connection failed: refused"));
        assert_eq!((out.status, out.duration_ms), (0, 0));
    }

    fn scripted_runner() -> Runner<Fake, Ticking> {
        Runner::with_clock(
            Fake {
                reply: Ok(response(b"hi", false)),
                sent: RefCell::default(),
            },
            Ticking {
                at: Cell::new(Duration::ZERO),
                step: Duration::from_millis(1),
            },
            SendOptions::default(),
        )
    }

    #[test]
    fn a_run_sends_what_the_pre_request_scripts_made_and_tests_the_response() {
        let runner = scripted_runner();
        let host = FakeHost {
            effects: vec![
                (
                    "global",
                    vec![set_env("token", "new"), set_header("X-A", "1")],
                ),
                (
                    "own test",
                    vec![Effect::Test {
                        name: "status".into(),
                        passed: true,
                    }],
                ),
            ],
            ..FakeHost::default()
        };
        let mut request: Request = SavedRequest::new_in("c".into(), "r".into()).into();
        request.url = "x.io/{{token}}".into();
        request.scripts.test = "own test".into();
        let global = Scripts {
            pre_request: "global".into(),
            test: String::new(),
            ..Scripts::default()
        };
        let mut env = env();

        let run = block_on(runner.run(&host, &global, request, Some(&mut env)));

        assert_eq!(*runner.transport.sent.borrow(), ["https://x.io/new"]);
        assert_eq!(run.url, "https://x.io/new");
        assert_eq!(run.response.map(|r| r.status), Some(200));
        assert_eq!(
            run.tests.tests,
            [TestResult {
                name: "status".into(),
                passed: true
            }]
        );
        assert!(run.pre_request.env_changed);
        assert_eq!(env.get("token"), Some("new"));
    }

    #[test]
    fn the_url_a_run_reports_is_the_one_sent_not_what_its_tests_set() {
        let runner = scripted_runner();
        let host = FakeHost {
            effects: vec![("own test", vec![set_env("token", "after")])],
            ..FakeHost::default()
        };
        let mut request: Request = SavedRequest::new_in("c".into(), "r".into()).into();
        request.url = "x.io/{{token}}".into();
        request.scripts.test = "own test".into();
        let mut env = env();

        let run = block_on(runner.run(&host, &Scripts::default(), request, Some(&mut env)));

        assert_eq!(env.get("token"), Some("after"));
        assert_eq!(*runner.transport.sent.borrow(), [run.url.as_str()]);
    }

    #[test]
    fn request_settings_override_the_runner_defaults() {
        let base = SendOptions::default();
        let mut request = Request::from(SavedRequest::new_in("c".into(), "r".into()));
        assert_eq!(
            request_options(base.clone(), &request),
            base,
            "nothing set: defaults"
        );

        request.timeout_ms = Some(5_000);
        request.follow_redirects = Some(false);
        request.max_redirects = Some(2);
        request.encode_url = Some(true);
        request.accept_invalid_certs = Some(false);
        assert_eq!(
            request_options(base.clone(), &request),
            SendOptions {
                timeout: Duration::from_millis(5_000),
                follow_redirects: false,
                max_redirects: 2,
                encode_url: true,
                accept_invalid_certs: Some(false),
                ..base
            }
        );

        let mut inherit = Request::from(SavedRequest::new_in("c".into(), "r".into()));
        let base_with_tls = SendOptions {
            accept_invalid_certs: Some(true),
            ..SendOptions::default()
        };
        assert_eq!(
            request_options(base_with_tls.clone(), &inherit).accept_invalid_certs,
            Some(true)
        );
        inherit.accept_invalid_certs = Some(false);
        assert_eq!(
            request_options(base_with_tls, &inherit).accept_invalid_certs,
            Some(false)
        );
    }

    #[test]
    fn a_request_timeout_wins_over_the_runner_default() {
        let base = SendOptions {
            timeout: Duration::from_secs(45),
            ..SendOptions::default()
        };
        let mut request = Request::from(SavedRequest::new_in("c".into(), "r".into()));
        assert_eq!(
            request_options(base.clone(), &request).timeout,
            Duration::from_secs(45)
        );
        request.timeout_ms = Some(1_500);
        assert_eq!(
            request_options(base.clone(), &request).timeout,
            Duration::from_millis(1_500)
        );
    }

    #[test]
    fn a_run_sends_with_the_request_s_own_options() {
        let runner = scripted_runner();
        let mut request: Request = SavedRequest::new_in("c".into(), "r".into()).into();
        request.url = "x.io/a".into();
        request.timeout_ms = Some(7_000);
        request.follow_redirects = Some(false);
        request.max_redirects = Some(3);
        request.encode_url = Some(true);
        assert_eq!(
            runner.options_for(&request),
            SendOptions {
                timeout: Duration::from_millis(7_000),
                follow_redirects: false,
                max_redirects: 3,
                encode_url: true,
                ..SendOptions::default()
            }
        );
    }

    #[test]
    fn a_failed_pre_request_script_sends_nothing() {
        let runner = scripted_runner();
        let mut request: Request = SavedRequest::new_in("c".into(), "r".into()).into();
        request.scripts.pre_request = "fail".into();
        request.scripts.test = "never".into();

        let run = block_on(runner.run(&FakeHost::default(), &Scripts::default(), request, None));

        assert!(runner.transport.sent.borrow().is_empty());
        assert!(run.response.is_none());
        assert_eq!(run.skipped, None);
        assert_eq!(
            run.pre_request.error.as_deref(),
            Some("Pre-request script error: line 1: boom")
        );
        assert_eq!(run.tests, ScriptsOutcome::default());
    }

    #[test]
    fn event_stream_requests_are_skipped_without_sending() {
        let runner = scripted_runner();
        let host = FakeHost {
            effects: vec![(
                "own test",
                vec![Effect::Test {
                    name: "never".into(),
                    passed: false,
                }],
            )],
            ..FakeHost::default()
        };
        let mut request: Request = SavedRequest::new_in("c".into(), "r".into()).into();
        request.url = "x.io/events".into();
        request.headers = vec![crate::domain::request::KeyValue {
            id: "h".into(),
            key: "Accept".into(),
            value: "application/json, text/event-stream".into(),
            enabled: true,
        }];
        request.scripts.test = "own test".into();

        let run = block_on(runner.run(&host, &Scripts::default(), request, None));

        assert_eq!(run.skipped, Some(SkipReason::EventStream));
        assert!(run.response.is_none());
        assert!(
            run.tests.tests.is_empty(),
            "tests don't run without a response"
        );
        assert!(runner.transport.sent.borrow().is_empty());
    }

    #[test]
    fn a_pre_request_script_that_asks_for_an_event_stream_is_skipped_too() {
        let runner = scripted_runner();
        let host = FakeHost {
            effects: vec![("pre", vec![set_header("Accept", "text/event-stream")])],
            ..FakeHost::default()
        };
        let mut request: Request = SavedRequest::new_in("c".into(), "r".into()).into();
        request.url = "x.io/events".into();
        request.scripts.pre_request = "pre".into();

        let run = block_on(runner.run(&host, &Scripts::default(), request, None));

        assert_eq!(run.skipped, Some(SkipReason::EventStream));
        assert!(runner.transport.sent.borrow().is_empty());
        assert!(run.pre_request.header_edits.iter().any(|edit| matches!(
            edit,
            crate::script::HeaderEdit::Set { name, value }
                if name == "Accept" && value == "text/event-stream"
        )));
    }

    #[test]
    fn an_accept_header_without_event_stream_still_sends() {
        let runner = scripted_runner();
        let mut request: Request = SavedRequest::new_in("c".into(), "r".into()).into();
        request.url = "x.io/a".into();
        request.headers = vec![crate::domain::request::KeyValue {
            id: "h".into(),
            key: "Accept".into(),
            value: "text/event-stream; q=0, application/json".into(),
            enabled: true,
        }];

        let run = block_on(runner.run(&FakeHost::default(), &Scripts::default(), request, None));

        assert_eq!(run.skipped, None);
        assert!(run.response.is_some());
        assert_eq!(*runner.transport.sent.borrow(), ["https://x.io/a"]);
    }
}
