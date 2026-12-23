//! Pre-request and test scripts, run through a [`ScriptHost`] whatever
//! language implements it.
//!
//! Each phase runs the global script, then the request's own. A script's
//! effects are applied when it ends: environment changes at once, so the next
//! script reads them, and everything else collected in a [`ScriptsOutcome`].

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;

use crate::domain::collection::ScriptFlow;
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
    /// The current collection-run data row, empty outside a data-driven run.
    pub iteration_data: Vec<(String, String)>,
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
    SetEnv {
        name: String,
        value: String,
    },
    SetHeader {
        name: String,
        value: String,
    },
    DeleteHeader(String),
    SetBody(String),
    SetUrl(String),
    SetMethod(String),
    SetRuntimeVar {
        name: String,
        value: String,
    },
    SetCollectionVar {
        name: String,
        value: String,
    },
    /// `set_next_request(name)`: jump to that request after this one;
    /// `None` stops the run after this request.
    SetNextRequest(Option<String>),
    SkipRequest,
    StopExecution,
    Test {
        name: String,
        passed: bool,
    },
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

/// Which script ran: a phase's global, collection, folder or request script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptSource {
    GlobalPreRequest,
    CollectionPreRequest,
    FolderPreRequest,
    PreRequest,
    GlobalTest,
    CollectionPostResponse,
    FolderPostResponse,
    PostResponse,
    CollectionTest,
    FolderTest,
    Test,
}

impl ScriptSource {
    /// "Global pre-request script", as its errors name it.
    pub fn label(self) -> &'static str {
        match self {
            Self::GlobalPreRequest => "Global pre-request script",
            Self::CollectionPreRequest => "Collection pre-request script",
            Self::FolderPreRequest => "Folder pre-request script",
            Self::PreRequest => "Pre-request script",
            Self::GlobalTest => "Global test script",
            Self::CollectionPostResponse => "Collection post-response script",
            Self::FolderPostResponse => "Folder post-response script",
            Self::PostResponse => "Post-response script",
            Self::CollectionTest => "Collection test script",
            Self::FolderTest => "Folder test script",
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

/// What a script asked the collection runner to do next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NextRequest {
    /// `set_next_request(null)`: stop the run after the current request.
    Stop,
    /// `set_next_request(name)`: jump to the request with this display name.
    Name(String),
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
    /// Runtime variable writes (`set_var`), in the order last set.
    pub runtime_vars: BTreeMap<String, String>,
    /// Collection variable writes (`set_collection_var`), last set wins.
    pub collection_vars: BTreeMap<String, String>,
    /// The last `set_next_request` call, if any.
    pub next_request: Option<NextRequest>,
    /// A script called `skip_request()`.
    pub skip_request: bool,
    /// A script called `stop_execution()`.
    pub stop_execution: bool,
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
                BodyKind::None
                | BodyKind::Xml
                | BodyKind::Text
                | BodyKind::Form
                | BodyKind::FormUrlEncoded => BodyKind::Text,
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
            iteration_data: Vec::new(),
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
            iteration_data: Vec::new(),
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

/// One folder's scripts in the chain, in the order the chain is assembled
/// (outermost first).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FolderScripts<'a> {
    pub pre_request: &'a str,
    pub post_response: &'a str,
    pub tests: &'a str,
}

/// Every collection and folder script that runs around one request.
#[derive(Debug, Clone, Copy, Default)]
pub struct ScriptChain<'a> {
    pub flow: ScriptFlow,
    pub collection_pre_request: &'a str,
    pub collection_post_response: &'a str,
    pub collection_tests: &'a str,
    /// Folders from outermost to innermost.
    pub folders: &'a [FolderScripts<'a>],
    /// The current collection-run data row as name/value pairs.
    pub iteration_data: &'a [(String, String)],
}

/// A phase's outcome and the variable scope with its runtime and collection
/// writes applied, for resolving the request or running the next phase.
#[derive(Debug, Clone)]
pub struct ScopedScripts {
    pub outcome: ScriptsOutcome,
    pub scope: VariableScope,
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

/// [`prepare_in`] with the collection's pre-request script, kept for callers
/// that don't use a full [`ScriptChain`].
pub fn prepare_with_collection_in(
    host: &impl ScriptHost,
    global: &str,
    collection_pre_request: &str,
    request: &mut Request,
    scope: &VariableScope,
    env: Option<&mut AppEnvironment>,
) -> ScriptsOutcome {
    let chain = ScriptChain {
        collection_pre_request,
        ..ScriptChain::default()
    };
    prepare_chain(host, global, &chain, request, scope, env).outcome
}

/// Runs the pre-request chain: global, then collection, folder (outermost to
/// innermost) and request pre-request scripts. Scripts see the headers, body,
/// variables and environment the ones before them left.
pub fn prepare_chain(
    host: &impl ScriptHost,
    global: &str,
    chain: &ScriptChain<'_>,
    request: &mut Request,
    scope: &VariableScope,
    env: Option<&mut AppEnvironment>,
) -> ScopedScripts {
    let scripts = pre_scripts(global, chain, request);
    let mut current = scope.clone();
    let outcome = run_scripts(
        host,
        &scripts,
        &mut current,
        chain.iteration_data,
        env,
        |done, variables, env| {
            if !done.changes_request() {
                return ScriptInput::pre_request_in(request, &with_env(variables, env));
            }
            let mut so_far = request.clone();
            done.apply_to(&mut so_far);
            ScriptInput::pre_request_in(&so_far, &with_env(variables, env))
        },
    );
    if outcome.error.is_none() {
        outcome.apply_to(request);
    }
    ScopedScripts {
        outcome,
        scope: current,
    }
}

fn pre_scripts<'a>(
    global: &'a str,
    chain: &'a ScriptChain<'a>,
    request: &'a Request,
) -> Vec<(ScriptSource, &'a str)> {
    let mut scripts = vec![
        (ScriptSource::GlobalPreRequest, global),
        (
            ScriptSource::CollectionPreRequest,
            chain.collection_pre_request,
        ),
    ];
    for folder in chain.folders {
        scripts.push((ScriptSource::FolderPreRequest, folder.pre_request));
    }
    scripts.push((
        ScriptSource::PreRequest,
        request.scripts.pre_request.as_str(),
    ));
    scripts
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
    let scope = VariableScope::from_env(env.as_deref());
    run_tests_in(host, global, request, response, &scope, env)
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

/// [`run_tests_in`] with the collection's post-response script and tests,
/// kept for callers that don't use a full [`ScriptChain`].
pub fn run_tests_with_collection_in(
    host: &impl ScriptHost,
    global: &str,
    collection: CollectionResponseScripts<'_>,
    request: &Request,
    response: &HttpResponse,
    scope: &VariableScope,
    env: Option<&mut AppEnvironment>,
) -> ScriptsOutcome {
    let chain = ScriptChain {
        collection_post_response: collection.post_response,
        collection_tests: collection.tests,
        ..ScriptChain::default()
    };
    run_response_chain(host, global, &chain, request, response, scope, env).outcome
}

/// Runs the response chain: global test script, post-response scripts and
/// then test scripts, ordered by the chain's flow and folders.
pub fn run_response_chain(
    host: &impl ScriptHost,
    global_test: &str,
    chain: &ScriptChain<'_>,
    request: &Request,
    response: &HttpResponse,
    scope: &VariableScope,
    env: Option<&mut AppEnvironment>,
) -> ScopedScripts {
    let scripts = response_scripts(global_test, chain, request);
    // As sent, before a test script changes a variable it was sent with.
    let sent = Sent::of(request, &with_env(scope, env.as_deref()));
    let mut current = scope.clone();
    let outcome = run_scripts(
        host,
        &scripts,
        &mut current,
        chain.iteration_data,
        env,
        |_, variables, env| sent.input(request, &with_env(variables, env), response),
    );
    ScopedScripts {
        outcome,
        scope: current,
    }
}

fn response_scripts<'a>(
    global: &'a str,
    chain: &'a ScriptChain<'a>,
    request: &'a Request,
) -> Vec<(ScriptSource, &'a str)> {
    let mut scripts = vec![(ScriptSource::GlobalTest, global)];
    let request_post = request.scripts.post_response.as_str();
    let request_test = request.scripts.test.as_str();
    match chain.flow {
        ScriptFlow::Sandwich => {
            scripts.push((ScriptSource::PostResponse, request_post));
            scripts.extend(
                chain
                    .folders
                    .iter()
                    .rev()
                    .map(|f| (ScriptSource::FolderPostResponse, f.post_response)),
            );
            scripts.push((
                ScriptSource::CollectionPostResponse,
                chain.collection_post_response,
            ));
            scripts.push((ScriptSource::Test, request_test));
            scripts.extend(
                chain
                    .folders
                    .iter()
                    .rev()
                    .map(|f| (ScriptSource::FolderTest, f.tests)),
            );
            scripts.push((ScriptSource::CollectionTest, chain.collection_tests));
        }
        ScriptFlow::Sequential => {
            scripts.push((
                ScriptSource::CollectionPostResponse,
                chain.collection_post_response,
            ));
            scripts.extend(
                chain
                    .folders
                    .iter()
                    .map(|f| (ScriptSource::FolderPostResponse, f.post_response)),
            );
            scripts.push((ScriptSource::PostResponse, request_post));
            scripts.push((ScriptSource::CollectionTest, chain.collection_tests));
            scripts.extend(
                chain
                    .folders
                    .iter()
                    .map(|f| (ScriptSource::FolderTest, f.tests)),
            );
            scripts.push((ScriptSource::Test, request_test));
        }
    }
    scripts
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
/// input `input` builds from what ran before it and the environment, scope
/// and outcome as they were left.
fn run_scripts(
    host: &impl ScriptHost,
    scripts: &[(ScriptSource, &str)],
    scope: &mut VariableScope,
    iteration_data: &[(String, String)],
    mut env: Option<&mut AppEnvironment>,
    mut input: impl FnMut(&ScriptsOutcome, &VariableScope, Option<&AppEnvironment>) -> ScriptInput,
) -> ScriptsOutcome {
    let mut outcome = ScriptsOutcome::default();
    for &(script, source) in scripts.iter().filter(|(_, s)| !s.trim().is_empty()) {
        let mut built = input(&outcome, scope, env.as_deref());
        built.iteration_data = iteration_data.to_vec();
        let effects = match host.run(source, built) {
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
                Effect::SetRuntimeVar { name, value } => {
                    scope.set_runtime_var(&name, &value);
                    outcome.runtime_vars.insert(name, value);
                }
                Effect::SetCollectionVar { name, value } => {
                    scope.set_collection_var(&name, &value);
                    outcome.collection_vars.insert(name, value);
                }
                Effect::SetNextRequest(name) => {
                    outcome.next_request = Some(match name {
                        Some(name) => NextRequest::Name(name),
                        None => NextRequest::Stop,
                    });
                }
                Effect::SkipRequest => outcome.skip_request = true,
                Effect::StopExecution => outcome.stop_execution = true,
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
            VariableLayer::ProcessEnv | VariableLayer::OAuth2(_) => Vec::new(),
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

    fn folder<'a>(
        pre_request: &'a str,
        post_response: &'a str,
        tests: &'a str,
    ) -> FolderScripts<'a> {
        FolderScripts {
            pre_request,
            post_response,
            tests,
        }
    }

    fn script_sources(host: &FakeHost) -> Vec<String> {
        host.inputs
            .borrow()
            .iter()
            .map(|(source, _)| source.clone())
            .collect()
    }

    fn run_pre_request(
        host: &impl ScriptHost,
        global: &str,
        collection_pre_request: &str,
        request: &Request,
        scope: &VariableScope,
        env: Option<&mut AppEnvironment>,
    ) -> ScriptsOutcome {
        let chain = ScriptChain {
            collection_pre_request,
            ..ScriptChain::default()
        };
        let mut request = request.clone();
        prepare_chain(host, global, &chain, &mut request, scope, env).outcome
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
    fn sandwich_flow_runs_collection_post_response_and_tests_around_the_request_test() {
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
                "own test",
                "collection tests"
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
        assert_eq!(names, ["post", "request", "collection"]);
    }

    #[test]
    fn script_chain_orders_collection_folders_and_request_for_both_flows() {
        let mut sent = request("request pre", "request test");
        sent.scripts.post_response = "request post".into();
        let iteration_data = vec![("id".to_owned(), "7".to_owned())];
        let folders = [
            folder("outer pre", "outer post", "outer test"),
            folder("inner pre", "inner post", "inner test"),
        ];

        let pre_host = FakeHost::default();
        let chain = ScriptChain {
            flow: ScriptFlow::Sandwich,
            collection_pre_request: "collection pre",
            collection_post_response: "collection post",
            collection_tests: "collection tests",
            folders: &folders,
            iteration_data: &iteration_data,
        };
        let prepared = prepare_chain(
            &pre_host,
            "global pre",
            &chain,
            &mut sent,
            &VariableScope::empty(),
            None,
        );
        assert!(prepared.outcome.error.is_none());
        assert_eq!(
            script_sources(&pre_host),
            [
                "global pre",
                "collection pre",
                "outer pre",
                "inner pre",
                "request pre"
            ]
        );
        assert!(
            pre_host
                .inputs
                .borrow()
                .iter()
                .all(|(_, input)| input.iteration_data == iteration_data)
        );

        let sandwich_host = FakeHost::default();
        let sandwich = run_response_chain(
            &sandwich_host,
            "global test",
            &chain,
            &sent,
            &HttpResponse::default(),
            &prepared.scope,
            None,
        );
        assert!(sandwich.outcome.error.is_none());
        assert_eq!(
            script_sources(&sandwich_host),
            [
                "global test",
                "request post",
                "inner post",
                "outer post",
                "collection post",
                "request test",
                "inner test",
                "outer test",
                "collection tests"
            ]
        );

        let sequential_host = FakeHost::default();
        let sequential = run_response_chain(
            &sequential_host,
            "global test",
            &ScriptChain {
                flow: ScriptFlow::Sequential,
                ..chain
            },
            &sent,
            &HttpResponse::default(),
            &prepared.scope,
            None,
        );
        assert!(sequential.outcome.error.is_none());
        assert_eq!(
            script_sources(&sequential_host),
            [
                "global test",
                "collection post",
                "outer post",
                "inner post",
                "request post",
                "collection tests",
                "outer test",
                "inner test",
                "request test"
            ]
        );
    }

    #[test]
    fn runtime_and_collection_writes_update_the_scope_for_later_scripts_and_the_outcome() {
        use crate::domain::environment::EnvVariable;
        use crate::vars::VariableLayer;

        let scope = VariableScope {
            layers: vec![
                VariableLayer::Global(BTreeMap::from([("shared".to_owned(), "global".to_owned())])),
                VariableLayer::Collection(vec![EnvVariable::new(
                    "tenant".to_owned(),
                    "old".to_owned(),
                )]),
                VariableLayer::Environment(vec![EnvVariable::new(
                    "shared".to_owned(),
                    "env".to_owned(),
                )]),
            ],
        };
        let host = FakeHost {
            effects: vec![(
                "global pre",
                vec![
                    Effect::SetRuntimeVar {
                        name: "token".into(),
                        value: "runtime".into(),
                    },
                    Effect::SetCollectionVar {
                        name: "tenant".into(),
                        value: "new".into(),
                    },
                ],
            )],
            ..FakeHost::default()
        };
        let mut sent = request("collection pre", "");
        sent.url = "https://api.test/{{token}}".into();
        let chain = ScriptChain {
            collection_pre_request: "collection pre",
            ..ScriptChain::default()
        };
        let prepared = prepare_chain(&host, "global pre", &chain, &mut sent, &scope, None);

        assert_eq!(
            prepared.outcome.runtime_vars,
            BTreeMap::from([("token".to_owned(), "runtime".to_owned())])
        );
        assert_eq!(
            prepared.outcome.collection_vars,
            BTreeMap::from([("tenant".to_owned(), "new".to_owned())])
        );
        let inputs = host.inputs.borrow();
        let collection_input = &inputs[1].1;
        assert!(
            collection_input
                .env
                .contains(&("token".to_owned(), "runtime".to_owned()))
        );
        assert!(
            collection_input
                .env
                .contains(&("tenant".to_owned(), "new".to_owned()))
        );
        assert_eq!(prepared.scope.get("token").as_deref(), Some("runtime"));
        assert_eq!(prepared.scope.get("tenant").as_deref(), Some("new"));
        assert_eq!(
            prepared.scope.get("shared").as_deref(),
            Some("env"),
            "a collection write stays below the environment layer"
        );
        drop(inputs);
        assert_eq!(
            sent.resolve_in(&prepared.scope).full_url(),
            "https://api.test/runtime"
        );
    }

    #[test]
    fn response_writes_flow_to_later_response_scripts_and_runner_control_is_collected() {
        let host = FakeHost {
            effects: vec![
                (
                    "request post",
                    vec![
                        Effect::SetRuntimeVar {
                            name: "late".into(),
                            value: "yes".into(),
                        },
                        Effect::SetCollectionVar {
                            name: "tenant".into(),
                            value: "later".into(),
                        },
                        Effect::StopExecution,
                    ],
                ),
                (
                    "request test",
                    vec![
                        Effect::SetNextRequest(Some("Next name".into())),
                        Effect::SkipRequest,
                    ],
                ),
            ],
            ..FakeHost::default()
        };
        let mut sent = request("", "request test");
        sent.scripts.post_response = "request post".into();
        let scope = VariableScope {
            layers: vec![VariableLayer::Collection(vec![
                crate::domain::environment::EnvVariable::new("tenant".to_owned(), "old".to_owned()),
            ])],
        };
        let chain = ScriptChain {
            collection_post_response: "collection post",
            collection_tests: "collection tests",
            ..ScriptChain::default()
        };
        let done = run_response_chain(
            &host,
            "",
            &chain,
            &sent,
            &HttpResponse::default(),
            &scope,
            None,
        );
        assert!(done.outcome.error.is_none());
        assert!(done.outcome.stop_execution);
        assert!(
            done.outcome.skip_request,
            "effects are collected whatever the phase"
        );
        assert_eq!(
            done.outcome.next_request,
            Some(NextRequest::Name("Next name".into()))
        );
        assert_eq!(
            done.outcome.runtime_vars,
            BTreeMap::from([("late".to_owned(), "yes".to_owned())])
        );
        assert_eq!(
            done.outcome.collection_vars,
            BTreeMap::from([("tenant".to_owned(), "later".to_owned())])
        );
        let inputs = host.inputs.borrow();
        assert!(
            inputs[1]
                .1
                .env
                .contains(&("late".to_owned(), "yes".to_owned())),
            "the request test sees the runtime variable its post script set"
        );
        assert!(
            inputs[1]
                .1
                .env
                .contains(&("tenant".to_owned(), "later".to_owned()))
        );
        drop(inputs);
        assert_eq!(done.scope.get("late").as_deref(), Some("yes"));
        assert_eq!(done.scope.get("tenant").as_deref(), Some("later"));

        let stop_host = FakeHost {
            effects: vec![("request test", vec![Effect::SetNextRequest(None)])],
            ..FakeHost::default()
        };
        let stopped = run_response_chain(
            &stop_host,
            "",
            &chain,
            &sent,
            &HttpResponse::default(),
            &scope,
            None,
        );
        assert_eq!(stopped.outcome.next_request, Some(NextRequest::Stop));
        assert!(!stopped.outcome.stop_execution);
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
    fn sandwich_flow_runs_request_post_response_before_collection_post_response() {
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
        assert_eq!(sources, ["own post", "collection post", "own test"]);
        assert_eq!(
            outcome.logs,
            [
                ScriptLog {
                    source: ScriptSource::PostResponse,
                    text: "p".into()
                },
                ScriptLog {
                    source: ScriptSource::CollectionPostResponse,
                    text: "c".into()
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

    #[test]
    fn folder_script_errors_use_the_folder_label_and_last_write_wins() {
        let host = FakeHost {
            effects: vec![
                (
                    "first",
                    vec![
                        Effect::SetRuntimeVar {
                            name: "token".into(),
                            value: "one".into(),
                        },
                        Effect::SetCollectionVar {
                            name: "tenant".into(),
                            value: "one".into(),
                        },
                    ],
                ),
                (
                    "second",
                    vec![
                        Effect::SetRuntimeVar {
                            name: "token".into(),
                            value: "two".into(),
                        },
                        Effect::SetCollectionVar {
                            name: "tenant".into(),
                            value: "two".into(),
                        },
                    ],
                ),
            ],
            ..FakeHost::default()
        };
        let mut sent = request("second", "");
        let folders = [folder("first", "", ""), folder("fail", "", "")];
        let mut chain = ScriptChain {
            folders: &folders[..1],
            ..ScriptChain::default()
        };
        let prepared = prepare_chain(&host, "", &chain, &mut sent, &VariableScope::empty(), None);
        assert!(prepared.outcome.error.is_none());
        assert_eq!(
            prepared.outcome.runtime_vars,
            BTreeMap::from([("token".to_owned(), "two".to_owned())])
        );
        assert_eq!(
            prepared.outcome.collection_vars,
            BTreeMap::from([("tenant".to_owned(), "two".to_owned())])
        );

        chain.folders = &folders[1..];
        let failed = prepare_chain(&host, "", &chain, &mut sent, &VariableScope::empty(), None);
        assert_eq!(
            failed.outcome.error.as_deref(),
            Some("Folder pre-request script error: line 1: boom")
        );
        assert_eq!(
            ScriptSource::FolderPostResponse.label(),
            "Folder post-response script"
        );
        assert_eq!(ScriptSource::FolderTest.label(), "Folder test script");
    }
}
