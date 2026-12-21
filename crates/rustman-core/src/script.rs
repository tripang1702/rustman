//! Pre-request and test scripts, run through a [`ScriptHost`] whatever
//! language implements it.
//!
//! Each phase runs the global script, then the request's own. A script's
//! effects are applied when it ends: environment changes at once, so the next
//! script reads them, and everything else collected in a [`ScriptsOutcome`].

use std::error::Error;
use std::fmt;

use crate::domain::environment::AppEnvironment;
use crate::domain::model::{BodyKind, Request};
use crate::domain::request::{HttpMethod, KeyValue};
use crate::domain::response::HttpResponse;
use crate::vars::{VariableLayer, VariableScope};

/// What a script can read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScriptInput {
    pub env: Vec<(String, String)>,
    /// The request's enabled headers before it is sent; the response's after.
    pub headers: Vec<(String, String)>,
    pub cookies: Vec<(String, String)>,
    /// The request body, in both phases.
    pub body: String,
    pub url: String,
    pub method: String,
    pub request_name: String,
    pub tags: Vec<String>,
    pub response: Option<ScriptResponse>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScriptResponse {
    pub status: u16,
    pub status_text: String,
    /// Response headers, sorted by lowercase name.
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub duration_ms: u64,
    pub url: String,
    pub size_bytes: usize,
}

/// Something a script asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    SetEnv { name: String, value: String },
    SetHeader { name: String, value: String },
    DeleteHeader(String),
    SetBody(String),
    SetUrl(String),
    SetMethod(String),
    Test { name: String, passed: bool },
    Log(String),
}

/// A header change a script asked for, in the order it asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeaderEdit {
    Set { name: String, value: String },
    Delete(String),
}

/// Why a script didn't run to the end, worded for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptError(String);

impl ScriptError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for ScriptError {}

/// Something that runs a script and reports what it asked for.
pub trait ScriptHost {
    fn run(&self, source: &str, input: ScriptInput) -> Result<Vec<Effect>, ScriptError>;
}

/// Which script ran: a phase's global script or the request's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptSource {
    GlobalPreRequest,
    CollectionPreRequest,
    PreRequest,
    GlobalTest,
    CollectionPostResponse,
    PostResponse,
    CollectionTest,
    Test,
}

impl ScriptSource {
    /// "Global pre-request script", as its errors name it.
    pub fn label(self) -> &'static str {
        match self {
            Self::GlobalPreRequest => "Global pre-request script",
            Self::CollectionPreRequest => "Collection pre-request script",
            Self::PreRequest => "Pre-request script",
            Self::GlobalTest => "Global test script",
            Self::CollectionPostResponse => "Collection post-response script",
            Self::PostResponse => "Post-response script",
            Self::CollectionTest => "Collection test script",
            Self::Test => "Test script",
        }
    }
}

/// A line a script printed, and the script that printed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptLog {
    pub source: ScriptSource,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestResult {
    pub name: String,
    pub passed: bool,
}

/// What a phase's scripts did, together.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScriptsOutcome {
    /// Header sets and deletes, in the order the scripts made them.
    pub header_edits: Vec<HeaderEdit>,
    /// The body last set, to send instead of the request's.
    pub body: Option<String>,
    /// The URL last set, to send instead of the request's.
    pub url: Option<String>,
    /// The method last set, to send instead of the request's.
    pub method: Option<HttpMethod>,
    pub tests: Vec<TestResult>,
    /// What the scripts printed, a failed script's earlier ones included.
    pub logs: Vec<ScriptLog>,
    /// Whether a script changed the environment, which then needs saving.
    pub env_changed: bool,
    /// `"<script> error: <why>"` for the script that failed. The scripts
    /// after it didn't run, and its own effects were dropped.
    pub error: Option<String>,
}

impl ScriptsOutcome {
    /// Whether the scripts changed the request itself, so the next script's
    /// input has to be built from the changed request.
    fn changes_request(&self) -> bool {
        !self.header_edits.is_empty()
            || self.body.is_some()
            || self.url.is_some()
            || self.method.is_some()
    }

    /// Applies the header edits, URL, method and body the scripts changed to
    /// `request`.
    fn apply_to(&self, request: &mut Request) {
        for edit in &self.header_edits {
            match edit {
                HeaderEdit::Set { name, value } => set_header(&mut request.headers, name, value),
                HeaderEdit::Delete(name) => delete_header(&mut request.headers, name),
            }
        }
        if let Some(url) = &self.url {
            request.url.clone_from(url);
        }
        if let Some(method) = &self.method {
            request.method = method.clone();
        }
        if let Some(body) = &self.body {
            request.body.text.clone_from(body);
            // The text is the whole body now: a GraphQL request's whole
            // document, and a body at all for one that had none or a form.
            request.body.kind = match request.body.kind {
                BodyKind::Json | BodyKind::GraphQl => BodyKind::Json,
                BodyKind::None | BodyKind::Text | BodyKind::Form => BodyKind::Text,
            };
        }
    }
}

/// Removes the enabled header rows named `name`, in any case.
fn delete_header(rows: &mut Vec<KeyValue>, name: &str) {
    rows.retain(|row| !(row.enabled && row.key.eq_ignore_ascii_case(name)));
}

/// Gives the enabled header rows named `name`, in any case, the one
/// `value`: the first of them takes it, under `name`, and the others go. A
/// header the request doesn't send yet is added as a new row.
fn set_header(rows: &mut Vec<KeyValue>, name: &str, value: &str) {
    let named = |row: &KeyValue| row.enabled && row.key.eq_ignore_ascii_case(name);
    let Some(first) = rows.iter().position(named) else {
        rows.push(KeyValue {
            id: uuid::Uuid::new_v4().to_string(),
            key: name.to_owned(),
            value: value.to_owned(),
            enabled: true,
        });
        return;
    };
    let mut index = 0;
    rows.retain(|row| {
        index += 1;
        index - 1 == first || !named(row)
    });
    let row = &mut rows[first];
    name.clone_into(&mut row.key);
    value.clone_into(&mut row.value);
}

impl ScriptInput {
    /// What a pre-request script reads: the request about to be resolved,
    /// so `{{variables}}` are still unfilled, and the body it would send.
    pub fn pre_request(request: &Request, env: Option<&AppEnvironment>) -> Self {
        Self::pre_request_in(request, &VariableScope::from_env(env))
    }

    /// [`ScriptInput::pre_request`] with every variable scope the request
    /// resolves against: `collection`, `folder`, `request` and `runtime`
    /// layers, plus the environment named `env`.
    pub fn pre_request_in(request: &Request, scope: &VariableScope) -> Self {
        Self {
            env: scope_pairs(scope),
            headers: enabled_pairs(&request.headers),
            cookies: cookie_pairs(request),
            body: request.resolve_in(scope).body.sent_text(),
            url: request.url.clone(),
            method: request.method.as_str().to_owned(),
            request_name: request.name.clone(),
            tags: request.tags.clone(),
            response: None,
        }
    }

    /// Test scripts read the response's headers, but the request's body and
    /// URL as `env` fills them in: `body()` answers "what did I send".
    pub fn test(request: &Request, env: Option<&AppEnvironment>, response: &HttpResponse) -> Self {
        Self::test_in(request, &VariableScope::from_env(env), response)
    }

    /// [`ScriptInput::test`] with every variable scope.
    pub fn test_in(request: &Request, scope: &VariableScope, response: &HttpResponse) -> Self {
        Sent::of(request, scope).input(request, scope, response)
    }
}

/// The URL and body text a request went out with.
struct Sent {
    url: String,
    body: String,
}

impl Sent {
    fn of(request: &Request, scope: &VariableScope) -> Self {
        let resolved = request.resolve_in(scope);
        Self {
            url: resolved.full_url(),
            body: resolved.body.sent_text(),
        }
    }

    fn input(
        &self,
        request: &Request,
        scope: &VariableScope,
        response: &HttpResponse,
    ) -> ScriptInput {
        ScriptInput {
            env: scope_pairs(scope),
            headers: response
                .headers
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            cookies: cookie_pairs(request),
            body: self.body.clone(),
            url: self.url.clone(),
            method: request.method.as_str().to_owned(),
            request_name: request.name.clone(),
            tags: request.tags.clone(),
            response: Some(ScriptResponse {
                status: response.status,
                status_text: response.status_text.clone(),
                headers: response_headers(response),
                body: response.body.clone(),
                duration_ms: response.duration_ms,
                url: self.url.clone(),
                size_bytes: response.body_size,
            }),
        }
    }
}

/// The response's headers as sorted pairs, so scripts and tests see a
/// stable order.
fn response_headers(response: &HttpResponse) -> Vec<(String, String)> {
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
    headers
}

/// Runs the global pre-request script, then `request`'s own, and unless one
/// failed applies the headers and body they set to `request`, which is then
/// ready to resolve and send.
pub fn prepare(
    host: &impl ScriptHost,
    global: &str,
    request: &mut Request,
    env: Option<&mut AppEnvironment>,
) -> ScriptsOutcome {
    let scope = VariableScope::from_env(env.as_deref());
    prepare_in(host, global, request, &scope, env)
}

/// [`prepare`] with the request's other variable scopes. Scripts see those
/// layers in `ScriptInput::env` and `{{variables}}` resolve against them;
/// `set_env` still writes to `env` only.
pub fn prepare_in(
    host: &impl ScriptHost,
    global: &str,
    request: &mut Request,
    scope: &VariableScope,
    env: Option<&mut AppEnvironment>,
) -> ScriptsOutcome {
    prepare_with_collection_in(host, global, "", request, scope, env)
}

/// [`prepare_in`] with the collection's pre-request script, which runs after
/// the global script and before the request's own.
pub fn prepare_with_collection_in(
    host: &impl ScriptHost,
    global: &str,
    collection_pre_request: &str,
    request: &mut Request,
    scope: &VariableScope,
    env: Option<&mut AppEnvironment>,
) -> ScriptsOutcome {
    let outcome = run_pre_request(host, global, collection_pre_request, request, scope, env);
    if outcome.error.is_none() {
        outcome.apply_to(request);
    }
    outcome
}

/// The pre-request scripts in order; each sees the headers and body the
/// ones before it set.
fn run_pre_request(
    host: &impl ScriptHost,
    global: &str,
    collection_pre_request: &str,
    request: &Request,
    scope: &VariableScope,
    env: Option<&mut AppEnvironment>,
) -> ScriptsOutcome {
    let scripts = [
        (ScriptSource::GlobalPreRequest, global),
        (ScriptSource::CollectionPreRequest, collection_pre_request),
        (
            ScriptSource::PreRequest,
            request.scripts.pre_request.as_str(),
        ),
    ];
    run_scripts(host, &scripts, env, |done, env| {
        if !done.changes_request() {
            return ScriptInput::pre_request_in(request, &with_env(scope, env));
        }
        let mut so_far = request.clone();
        done.apply_to(&mut so_far);
        ScriptInput::pre_request_in(&so_far, &with_env(scope, env))
    })
}

/// Runs the global test script, then `request`'s own, against `response`.
/// `request` is the one that was sent, as [`prepare`] left it.
pub fn run_tests(
    host: &impl ScriptHost,
    global: &str,
    request: &Request,
    response: &HttpResponse,
    env: Option<&mut AppEnvironment>,
) -> ScriptsOutcome {
    run_tests_in(
        host,
        global,
        request,
        response,
        &VariableScope::from_env(env.as_deref()),
        env,
    )
}

/// [`run_tests`] with the request's other variable scopes.
pub fn run_tests_in(
    host: &impl ScriptHost,
    global: &str,
    request: &Request,
    response: &HttpResponse,
    scope: &VariableScope,
    env: Option<&mut AppEnvironment>,
) -> ScriptsOutcome {
    run_tests_with_collection_in(
        host,
        global,
        CollectionResponseScripts::default(),
        request,
        response,
        scope,
        env,
    )
}

/// The collection scripts a response runs before the request's own test.
#[derive(Debug, Clone, Copy, Default)]
pub struct CollectionResponseScripts<'a> {
    pub post_response: &'a str,
    pub tests: &'a str,
}

/// [`run_tests_in`] with the collection's post-response script and tests:
/// global tests, then the collection post-response script, its tests, and
/// finally the request's own test script.
pub fn run_tests_with_collection_in(
    host: &impl ScriptHost,
    global: &str,
    collection: CollectionResponseScripts<'_>,
    request: &Request,
    response: &HttpResponse,
    scope: &VariableScope,
    env: Option<&mut AppEnvironment>,
) -> ScriptsOutcome {
    let scripts = [
        (ScriptSource::GlobalTest, global),
        (
            ScriptSource::CollectionPostResponse,
            collection.post_response,
        ),
        (
            ScriptSource::PostResponse,
            request.scripts.post_response.as_str(),
        ),
        (ScriptSource::CollectionTest, collection.tests),
        (ScriptSource::Test, request.scripts.test.as_str()),
    ];
    // As sent, before a test script changes a variable it was sent with.
    let sent = Sent::of(request, &with_env(scope, env.as_deref()));
    run_scripts(host, &scripts, env, |_, env| {
        sent.input(request, &with_env(scope, env), response)
    })
}

/// `scope` with `env` as its current environment: the top `Environment`
/// layer (the environment itself, with its ancestors below it) is replaced
/// with `env`'s rows, so a script's `set_env` is what resolves next. With
/// no `env`, no environment layer applies.
pub fn with_env(scope: &VariableScope, env: Option<&AppEnvironment>) -> VariableScope {
    let mut layers = scope.layers.clone();
    let top_env = layers
        .iter()
        .rposition(|l| matches!(l, VariableLayer::Environment(_)));
    match (top_env, env) {
        (Some(i), Some(env)) => layers[i] = VariableLayer::Environment(env.variables.clone()),
        (None, Some(env)) => {
            // No environment layer yet: put it where environments belong,
            // after process/global/collection and before folders, request
            // and runtime.
            let at = layers
                .iter()
                .position(|l| {
                    matches!(
                        l,
                        VariableLayer::Folder(_)
                            | VariableLayer::Request(_)
                            | VariableLayer::Runtime(_)
                    )
                })
                .unwrap_or(layers.len());
            layers.insert(at, VariableLayer::Environment(env.variables.clone()));
        }
        (_, None) => layers.retain(|l| !matches!(l, VariableLayer::Environment(_))),
    }
    VariableScope { layers }
}

/// Runs the non-blank `scripts` in order until one fails, each with the
/// input `input` builds from what ran before it and the environment as it
/// left it.
fn run_scripts(
    host: &impl ScriptHost,
    scripts: &[(ScriptSource, &str)],
    mut env: Option<&mut AppEnvironment>,
    mut input: impl FnMut(&ScriptsOutcome, Option<&AppEnvironment>) -> ScriptInput,
) -> ScriptsOutcome {
    let mut outcome = ScriptsOutcome::default();
    for &(script, source) in scripts.iter().filter(|(_, s)| !s.trim().is_empty()) {
        let effects = match host.run(source, input(&outcome, env.as_deref())) {
            Ok(effects) => effects,
            Err(e) => {
                outcome.error = Some(format!("{} error: {e}", script.label()));
                break;
            }
        };
        for effect in effects {
            match effect {
                Effect::SetEnv { name, value } => {
                    if let Some(env) = env.as_deref_mut() {
                        env.set(&name, value);
                        outcome.env_changed = true;
                    }
                }
                Effect::SetHeader { name, value } => {
                    outcome.header_edits.push(HeaderEdit::Set { name, value });
                }
                Effect::DeleteHeader(name) => outcome.header_edits.push(HeaderEdit::Delete(name)),
                Effect::SetBody(body) => outcome.body = Some(body),
                Effect::SetUrl(url) => outcome.url = Some(url),
                Effect::SetMethod(method) => {
                    if let Ok(method) = method.parse::<HttpMethod>() {
                        outcome.method = Some(method);
                    }
                }
                Effect::Test { name, passed } => outcome.tests.push(TestResult { name, passed }),
                Effect::Log(text) => outcome.logs.push(ScriptLog {
                    source: script,
                    text,
                }),
            }
        }
    }
    outcome
}

/// Every variable a script reads in `env()`: all scopes merged, the highest
/// layer winning, in scope order with no repeated names.
fn scope_pairs(scope: &VariableScope) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for layer in scope.layers.iter().rev() {
        let names: Vec<String> = match layer {
            VariableLayer::Runtime(map)
            | VariableLayer::Global(map)
            | VariableLayer::DotEnv(map) => map.keys().cloned().collect(),
            VariableLayer::Request(rows)
            | VariableLayer::Folder(rows)
            | VariableLayer::Environment(rows)
            | VariableLayer::Collection(rows) => rows
                .iter()
                .filter(|v| v.enabled && !v.key.trim().is_empty())
                .map(|v| v.key.trim().to_owned())
                .collect(),
            VariableLayer::ProcessEnv => Vec::new(),
        };
        for name in names {
            if !seen.insert(name.clone()) {
                continue;
            }
            if let Some(value) = layer.get(&name) {
                pairs.push((name, value));
            }
        }
    }
    pairs
}

fn enabled_pairs(rows: &[KeyValue]) -> Vec<(String, String)> {
    rows.iter()
        .filter(|kv| kv.enabled && !kv.key.is_empty())
        .map(|kv| (kv.key.clone(), kv.value.clone()))
        .collect()
}

/// The structured cookies, then the ones in the raw `Cookie` string under
/// Auth: a browser's `Cookie:` header is naturally pasted there, and
/// `cookie()` should find its names too.
fn cookie_pairs(request: &Request) -> Vec<(String, String)> {
    let mut pairs = enabled_pairs(&request.script_cookies);
    pairs.extend(request.auth.cookie.cookies.split(';').filter_map(|part| {
        let (name, value) = part.split_once('=')?;
        let name = name.trim();
        (!name.is_empty()).then(|| (name.to_owned(), value.trim().to_owned()))
    }));
    pairs
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::domain::collection::SavedRequest;

    /// Answers each script by name with canned effects, and records the
    /// input each one was given. A script named `fail` fails.
    #[derive(Default)]
    pub(crate) struct FakeHost {
        pub(crate) effects: Vec<(&'static str, Vec<Effect>)>,
        pub(crate) inputs: RefCell<Vec<(String, ScriptInput)>>,
    }

    impl ScriptHost for FakeHost {
        fn run(&self, source: &str, input: ScriptInput) -> Result<Vec<Effect>, ScriptError> {
            self.inputs.borrow_mut().push((source.to_owned(), input));
            if source == "fail" {
                return Err(ScriptError::new("line 1: boom"));
            }
            Ok(self
                .effects
                .iter()
                .find(|(name, _)| *name == source)
                .map(|(_, effects)| effects.clone())
                .unwrap_or_default())
        }
    }

    pub(crate) fn set_env(name: &str, value: &str) -> Effect {
        Effect::SetEnv {
            name: name.to_owned(),
            value: value.to_owned(),
        }
    }

    pub(crate) fn set_header(name: &str, value: &str) -> Effect {
        Effect::SetHeader {
            name: name.to_owned(),
            value: value.to_owned(),
        }
    }

    pub(crate) fn env() -> AppEnvironment {
        AppEnvironment {
            id: "e".into(),
            name: "e".into(),
            variables: vec![crate::domain::environment::EnvVariable::new(
                "token".into(),
                "old".into(),
            )],
            is_active: true,
            color: None,
            parent_id: None,
        }
    }

    fn request(pre_request: &str, test: &str) -> Request {
        let mut request: Request = SavedRequest::new_in("c".into(), "r".into()).into();
        request.scripts.pre_request = pre_request.to_owned();
        request.scripts.test = test.to_owned();
        request.body.kind = BodyKind::Text;
        request.body.text = "typed".to_owned();
        request
    }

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

    fn pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    /// `set_header` sets the header: every enabled row of that name, in any
    /// case, becomes the one value, where the first of them was.
    #[test]
    fn set_header_replaces_the_rows_of_that_name_in_place() {
        let host = FakeHost {
            effects: vec![
                ("global", vec![set_header("x-token", "new")]),
                ("own", vec![set_header("X-Added", "1")]),
            ],
            ..FakeHost::default()
        };
        let mut sent = request("own", "");
        sent.headers = vec![
            row("Accept", "*/*", true),
            row("X-Token", "old", true),
            row("X-TOKEN", "older", true),
            row("X-Token", "off", false),
        ];

        assert_eq!(prepare(&host, "global", &mut sent, None).error, None);

        assert_eq!(
            host.inputs.borrow()[1].1.headers,
            pairs(&[("Accept", "*/*"), ("x-token", "new")]),
            "the next script reads the value set"
        );
        assert_eq!(
            rows(&sent.headers),
            [
                ("Accept", "*/*", true),
                ("x-token", "new", true),
                ("X-Token", "off", false),
                ("X-Added", "1", true)
            ]
        );
    }

    /// The body a script sets is the one sent, whatever the request had;
    /// `body()` reads the body that goes out.
    #[test]
    fn set_body_sends_that_body_and_body_reads_what_is_sent() {
        use crate::domain::model::Body;
        let host = FakeHost {
            effects: vec![("global", vec![Effect::SetBody("{\"a\": 1}".into())])],
            ..FakeHost::default()
        };
        for kind in [BodyKind::None, BodyKind::Form, BodyKind::Text] {
            let mut sent = request("own", "");
            sent.body.kind = kind;
            prepare(&host, "global", &mut sent, None);
            assert_eq!(sent.body.effective(), Body::Text("{\"a\": 1}"), "{kind:?}");
        }
        let mut graphql = request("own", "");
        graphql.body.kind = BodyKind::GraphQl;
        graphql.body.text = "{ me }".into();
        assert_eq!(
            ScriptInput::pre_request(&graphql, None).body,
            r#"{"query":"{ me }"}"#
        );
        prepare(&host, "global", &mut graphql, None);
        assert_eq!(
            graphql.body.effective(),
            Body::Json("{\"a\": 1}"),
            "the whole document"
        );

        let mut none = request("", "");
        none.body.kind = BodyKind::None;
        assert_eq!(
            ScriptInput::pre_request(&none, None).body,
            "",
            "nothing is sent"
        );
    }

    /// In a test script, `body()` and `url()` are what went out, with the
    /// `{{variables}}` filled in as they were sent.
    #[test]
    fn test_scripts_read_the_sent_body_and_url_with_variables_filled_in() {
        let host = FakeHost {
            effects: vec![("global", vec![set_env("token", "changed")])],
            ..FakeHost::default()
        };
        let mut sent = request("", "own");
        sent.url = "{{host}}/items?t={{token}}".into();
        sent.params = vec![row("t", "{{token}}", true)];
        sent.body.kind = BodyKind::Json;
        sent.body.text = "{\"token\": \"{{token}}\"}".into();
        let mut env = env();
        env.set("host", "api.example.com".into());

        run_tests(
            &host,
            "global",
            &sent,
            &HttpResponse::default(),
            Some(&mut env),
        );

        let inputs = host.inputs.borrow();
        let own = &inputs[1].1;
        assert_eq!(own.url, "https://api.example.com/items?t=old");
        assert_eq!(
            own.body, "{\"token\": \"old\"}",
            "as sent, before the global test script's change"
        );
    }

    #[test]
    fn the_request_script_sees_what_the_global_one_set() {
        let host = FakeHost {
            effects: vec![(
                "global",
                vec![
                    set_env("token", "new"),
                    set_header("X-A", "1"),
                    Effect::SetBody("from global".into()),
                    Effect::Log("hi".into()),
                ],
            )],
            ..FakeHost::default()
        };
        let mut env = env();

        let outcome = run_pre_request(
            &host,
            "global",
            "",
            &request("own", ""),
            &VariableScope::empty(),
            Some(&mut env),
        );

        let inputs = host.inputs.borrow();
        let (_, own) = &inputs[1];
        assert_eq!(own.env, [("token".to_owned(), "new".to_owned())]);
        assert_eq!(own.headers, [("X-A".to_owned(), "1".to_owned())]);
        assert_eq!(own.body, "from global");
        assert_eq!(
            inputs[0].1.body, "typed",
            "the global script saw the typed body"
        );
        assert!(outcome.env_changed && outcome.error.is_none());
        assert_eq!(
            outcome.logs,
            [ScriptLog {
                source: ScriptSource::GlobalPreRequest,
                text: "hi".into()
            }]
        );
        assert_eq!(env.get("token"), Some("new"));
    }

    #[test]
    fn a_failing_script_stops_the_phase_and_names_itself() {
        let host = FakeHost {
            effects: vec![("global", vec![set_env("token", "new")])],
            ..FakeHost::default()
        };
        let mut env = env();

        let outcome = run_pre_request(
            &host,
            "global",
            "",
            &request("fail", ""),
            &VariableScope::empty(),
            Some(&mut env),
        );
        assert_eq!(
            outcome.error.as_deref(),
            Some("Pre-request script error: line 1: boom")
        );
        assert!(outcome.env_changed, "the global script's change stands");

        let outcome = run_tests(
            &host,
            "fail",
            &request("", "never"),
            &HttpResponse::default(),
            None,
        );
        assert_eq!(
            outcome.error.as_deref(),
            Some("Global test script error: line 1: boom")
        );
        assert_eq!(
            host.inputs.borrow().len(),
            3,
            "the request's test script didn't run"
        );
    }

    #[test]
    fn a_failing_script_keeps_what_the_scripts_before_it_printed() {
        let host = FakeHost {
            effects: vec![("global", vec![Effect::Log("from global".into())])],
            ..FakeHost::default()
        };
        let outcome = run_tests(
            &host,
            "global",
            &request("", "fail"),
            &HttpResponse::default(),
            None,
        );
        assert_eq!(
            outcome.error.as_deref(),
            Some("Test script error: line 1: boom")
        );
        assert_eq!(
            outcome.logs,
            [ScriptLog {
                source: ScriptSource::GlobalTest,
                text: "from global".into()
            }]
        );
    }

    #[test]
    fn blank_scripts_do_not_run_and_no_environment_takes_no_changes() {
        let host = FakeHost {
            effects: vec![("own", vec![set_env("token", "new")])],
            ..FakeHost::default()
        };
        let outcome = run_pre_request(
            &host,
            "  \n",
            "",
            &request("own", ""),
            &VariableScope::empty(),
            None,
        );
        assert_eq!(host.inputs.borrow().len(), 1);
        assert!(!outcome.env_changed);
    }

    #[test]
    fn test_scripts_read_the_response_and_the_request_body() {
        let host = FakeHost {
            effects: vec![(
                "own",
                vec![Effect::Test {
                    name: "ok".into(),
                    passed: true,
                }],
            )],
            ..FakeHost::default()
        };
        let mut response = HttpResponse {
            status: 201,
            body: "made".into(),
            ..HttpResponse::default()
        };
        response.headers.insert("x-id".into(), "7".into());

        let outcome = run_tests(&host, "", &request("", "own"), &response, None);

        let input = &host.inputs.borrow()[0].1;
        assert_eq!(input.headers, [("x-id".to_owned(), "7".to_owned())]);
        assert_eq!(input.body, "typed");
        assert_eq!(
            input.response,
            Some(ScriptResponse {
                status: 201,
                status_text: String::new(),
                headers: vec![("x-id".into(), "7".into())],
                body: "made".into(),
                duration_ms: 0,
                url: String::new(),
                size_bytes: 0,
            })
        );
        assert_eq!(
            outcome.tests,
            [TestResult {
                name: "ok".into(),
                passed: true
            }]
        );
    }

    #[test]
    fn cookies_come_from_the_list_and_the_raw_cookie_string() {
        let mut request = request("", "");
        request.script_cookies = vec![KeyValue {
            id: "1".into(),
            key: "session".into(),
            value: "abc".into(),
            enabled: true,
        }];
        request.auth.cookie.cookies = "a=1; =skip; b = 2 ;junk".into();
        assert_eq!(
            ScriptInput::pre_request(&request, None).cookies,
            [
                ("session".to_owned(), "abc".to_owned()),
                ("a".to_owned(), "1".to_owned()),
                ("b".to_owned(), "2".to_owned())
            ]
        );
    }

    #[test]
    fn a_failed_phase_leaves_the_request_as_it_was() {
        let host = FakeHost {
            effects: vec![("global", vec![set_header("X-A", "1")])],
            ..FakeHost::default()
        };
        let mut sent = request("own", "");
        assert!(prepare(&host, "global", &mut sent, None).error.is_none());
        assert_eq!(sent.headers.len(), 1);

        let mut failed = request("fail", "");
        assert!(prepare(&host, "global", &mut failed, None).error.is_some());
        assert!(failed.headers.is_empty());
    }

    #[test]
    fn collection_pre_request_runs_between_global_and_request_scripts() {
        let host = FakeHost {
            effects: vec![
                ("global", vec![set_header("X-Global", "1")]),
                (
                    "collection pre",
                    vec![set_header("X-Collection", "1"), Effect::Log("c".into())],
                ),
                ("own pre", vec![set_header("X-Own", "1")]),
            ],
            ..FakeHost::default()
        };
        let mut sent = request("own pre", "");
        let outcome = prepare_with_collection_in(
            &host,
            "global",
            "collection pre",
            &mut sent,
            &VariableScope::empty(),
            None,
        );
        let inputs = host.inputs.borrow();
        let sources: Vec<&str> = inputs.iter().map(|(source, _)| source.as_str()).collect();
        assert_eq!(sources, ["global", "collection pre", "own pre"]);
        assert_eq!(inputs[1].1.headers, pairs(&[("X-Global", "1")]));
        assert_eq!(
            inputs[2].1.headers,
            pairs(&[("X-Global", "1"), ("X-Collection", "1")])
        );
        assert_eq!(
            outcome.logs,
            [ScriptLog {
                source: ScriptSource::CollectionPreRequest,
                text: "c".into()
            }]
        );
        assert_eq!(
            rows(&sent.headers),
            [
                ("X-Global", "1", true),
                ("X-Collection", "1", true),
                ("X-Own", "1", true)
            ]
        );
    }

    #[test]
    fn a_failing_collection_pre_request_stops_the_request_script() {
        let host = FakeHost::default();
        let mut sent = request("never", "");
        let outcome =
            prepare_with_collection_in(&host, "", "fail", &mut sent, &VariableScope::empty(), None);
        assert_eq!(
            outcome.error.as_deref(),
            Some("Collection pre-request script error: line 1: boom")
        );
        assert_eq!(
            host.inputs.borrow().len(),
            1,
            "the request script didn't run"
        );
    }

    #[test]
    fn collection_post_response_and_tests_run_before_the_request_test() {
        let host = FakeHost {
            effects: vec![
                ("global tests", vec![Effect::Log("g".into())]),
                (
                    "collection post",
                    vec![
                        Effect::Test {
                            name: "post".into(),
                            passed: true,
                        },
                        Effect::Log("p".into()),
                    ],
                ),
                (
                    "collection tests",
                    vec![Effect::Test {
                        name: "collection".into(),
                        passed: true,
                    }],
                ),
                (
                    "own test",
                    vec![Effect::Test {
                        name: "request".into(),
                        passed: true,
                    }],
                ),
            ],
            ..FakeHost::default()
        };
        let outcome = run_tests_with_collection_in(
            &host,
            "global tests",
            CollectionResponseScripts {
                post_response: "collection post",
                tests: "collection tests",
            },
            &request("", "own test"),
            &HttpResponse::default(),
            &VariableScope::empty(),
            None,
        );
        let sources: Vec<String> = host
            .inputs
            .borrow()
            .iter()
            .map(|(source, _)| source.clone())
            .collect();
        assert_eq!(
            sources,
            [
                "global tests",
                "collection post",
                "collection tests",
                "own test"
            ]
        );
        assert_eq!(
            outcome.logs,
            [
                ScriptLog {
                    source: ScriptSource::GlobalTest,
                    text: "g".into()
                },
                ScriptLog {
                    source: ScriptSource::CollectionPostResponse,
                    text: "p".into()
                }
            ]
        );
        let names: Vec<&str> = outcome.tests.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["post", "collection", "request"]);
    }

    #[test]
    fn script_changes_apply_to_the_outgoing_request() {
        let outcome = ScriptsOutcome {
            header_edits: vec![HeaderEdit::Set {
                name: "X-A".into(),
                value: "1".into(),
            }],
            body: Some("swapped".into()),
            url: Some("https://api.test/new".into()),
            method: Some(HttpMethod::Post),
            ..ScriptsOutcome::default()
        };
        let mut request = request("", "");
        outcome.apply_to(&mut request);
        assert_eq!(request.body.text, "swapped");
        assert_eq!(request.url, "https://api.test/new");
        assert_eq!(request.method, HttpMethod::Post);
        assert_eq!(
            (request.headers[0].key.as_str(), request.headers[0].enabled),
            ("X-A", true)
        );
    }

    #[test]
    fn header_edits_apply_in_the_order_the_scripts_made_them() {
        let mut removed = request("", "");
        removed.scripts.pre_request = "own".into();
        removed.headers = vec![row("X-Old", "1", true), row("X-Other", "2", true)];
        let host = FakeHost {
            effects: vec![(
                "own",
                vec![
                    set_header("x-old", "new"),
                    Effect::DeleteHeader("X-Old".into()),
                ],
            )],
            ..FakeHost::default()
        };
        assert!(prepare(&host, "", &mut removed, None).error.is_none());
        assert_eq!(rows(&removed.headers), [("X-Other", "2", true)]);

        let mut re_added = request("", "");
        re_added.scripts.pre_request = "own".into();
        re_added.headers = vec![row("X-Old", "1", true)];
        let host = FakeHost {
            effects: vec![(
                "own",
                vec![
                    Effect::DeleteHeader("X-Old".into()),
                    set_header("X-Old", "new"),
                ],
            )],
            ..FakeHost::default()
        };
        assert!(prepare(&host, "", &mut re_added, None).error.is_none());
        assert_eq!(rows(&re_added.headers), [("X-Old", "new", true)]);
    }

    #[test]
    fn a_script_can_change_url_and_method_and_the_next_script_sees_it() {
        let host = FakeHost {
            effects: vec![(
                "global",
                vec![
                    Effect::SetUrl("https://api.test/new".into()),
                    Effect::SetMethod("put".into()),
                ],
            )],
            ..FakeHost::default()
        };
        let mut sent = request("own", "");
        sent.url = "https://api.test/old".into();
        sent.method = HttpMethod::Get;
        assert!(prepare(&host, "global", &mut sent, None).error.is_none());
        let inputs = host.inputs.borrow();
        assert_eq!(inputs[1].1.url, "https://api.test/new");
        assert_eq!(inputs[1].1.method, "PUT");
        assert_eq!(sent.url, "https://api.test/new");
        assert_eq!(sent.method, HttpMethod::Put);
    }

    #[test]
    fn post_response_script_runs_after_collection_post_response_and_before_tests() {
        let host = FakeHost {
            effects: vec![
                ("collection post", vec![Effect::Log("c".into())]),
                ("own post", vec![Effect::Log("p".into())]),
                (
                    "own test",
                    vec![Effect::Test {
                        name: "t".into(),
                        passed: true,
                    }],
                ),
            ],
            ..FakeHost::default()
        };
        let mut sent = request("", "own test");
        sent.scripts.post_response = "own post".into();
        let outcome = run_tests_with_collection_in(
            &host,
            "",
            CollectionResponseScripts {
                post_response: "collection post",
                tests: "",
            },
            &sent,
            &HttpResponse::default(),
            &VariableScope::empty(),
            None,
        );
        let sources: Vec<String> = host
            .inputs
            .borrow()
            .iter()
            .map(|(source, _)| source.clone())
            .collect();
        assert_eq!(sources, ["collection post", "own post", "own test"]);
        assert_eq!(
            outcome.logs,
            [
                ScriptLog {
                    source: ScriptSource::CollectionPostResponse,
                    text: "c".into()
                },
                ScriptLog {
                    source: ScriptSource::PostResponse,
                    text: "p".into()
                }
            ]
        );
    }

    #[test]
    fn test_scripts_see_response_metadata_and_request_metadata() {
        let host = FakeHost::default();
        let mut sent = request("", "own");
        sent.name = "List items".into();
        sent.method = HttpMethod::Post;
        sent.tags = vec!["smoke".into()];
        sent.url = "https://api.example.com/items".into();
        let mut response = HttpResponse {
            status: 201,
            status_text: "Created".into(),
            body: "{\"id\": 7}".into(),
            body_size: 8,
            duration_ms: 17,
            ..HttpResponse::default()
        };
        response.headers.insert("x-z".into(), "1".into());
        response
            .headers
            .insert("content-type".into(), "application/json".into());

        let input = ScriptInput::test(&sent, None, &response);
        assert_eq!(input.method, "POST");
        assert_eq!(input.request_name, "List items");
        assert_eq!(input.tags, ["smoke"]);
        let response_input = input.response.expect("response input");
        assert_eq!(response_input.status, 201);
        assert_eq!(response_input.status_text, "Created");
        assert_eq!(
            response_input.headers,
            [
                ("content-type".to_owned(), "application/json".to_owned()),
                ("x-z".to_owned(), "1".to_owned())
            ],
            "headers are sorted by name"
        );
        assert_eq!(response_input.duration_ms, 17);
        assert_eq!(response_input.url, "https://api.example.com/items");
        assert_eq!(response_input.size_bytes, 8);

        let pre = ScriptInput::pre_request(&sent, None);
        assert_eq!(pre.method, "POST");
        assert_eq!(pre.request_name, "List items");
        assert_eq!(pre.tags, ["smoke"]);
        let _ = host;
    }
}
