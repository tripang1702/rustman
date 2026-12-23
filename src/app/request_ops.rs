use std::time::Duration;

use iced::Task;
use rustman_core::domain::collection::CollectionSettings;
use rustman_core::domain::group::folder_auth_chain;
use rustman_core::domain::model::{resolve_auth_settings, Request};
use rustman_core::run::{BodySize, Execution, Response, SendOptions, request_options};
use rustman_core::script::{ScopedScripts, prepare_chain};
use rustman_core::store::{Change, WorkspaceStore};

use crate::{
    domain::{collection::SavedRequest, response::HttpResponse},
    jobs::JobKind,
    message::{AppMsg, FormatTarget, Message},
    services::http::{HttpResult, OpenedResponse, ReqwestTransport},
    services::format,
    state::tabs::{SseReceiverSlot, RequestTabState},
};


use super::scripting::{self, Engine};
use super::AppState;

pub(crate) fn format_body(
    tab: &mut RequestTabState,
    text: String,
    target: FormatTarget,
) -> Task<Message> {
    let use_tabs = tab.body_indent_tabs;
    let tab_id = tab.id.clone();
    let (generation, cancel) = tab.jobs.start(JobKind::Format);
    Task::perform(
        async move {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => AppMsg::Noop,
                out = tokio::task::spawn_blocking(move || format::pretty_json(&text, use_tabs).filter(|pretty| *pretty != text)) => {
                    match out {
                        Ok(Some(text)) => AppMsg::Formatted { generation, tab_id, target, text },
                        _ => AppMsg::Noop,
                    }
                }
            }
        },
        Message::App,
    )
}

/// Ends the active tab's send before anything went out, with `error` as its
/// outcome. A send still out from before is dropped: its late response
/// would otherwise land over this one.
fn fail_before_sending(state: &mut AppState, error: String) {
    let tab = state.tabs.active_tab_mut();
    tab.jobs.cancel(JobKind::Request);
    tab.sse.stop();
    tab.is_loading = false;
    tab.reset_response_preview();
    tab.viewer_processing = false;
    tab.response = Some(HttpResponse {
        error: Some(error),
        ..Default::default()
    });
}

/// What the background send produced: a complete response, an open SSE
/// stream, or nothing when it was cancelled before either arrived.
enum SendOutcome {
    Cancelled,
    Response(HttpResult),
    EventStream {
        tab_id: String,
        generation: u64,
        response: HttpResponse,
    },
}

/// The headers of an SSE response as a normal `HttpResponse`, with an empty
/// body for the streamed events to fill in.
fn sse_metadata(
    status: u16,
    reason: String,
    headers: rustman_core::domain::headers::Headers,
    redirects: Vec<rustman_core::domain::response::Redirect>,
    duration: Duration,
) -> HttpResponse {
    let mut response = HttpResponse::from(Execution {
        duration,
        outcome: Ok(Response {
            status,
            reason,
            headers,
            body: Vec::new(),
            truncated: false,
            size: BodySize::default(),
            redirects,
        }),
    });
    // The body has not been read from the wire as one block.
    response.wire_size = None;
    response
}

/// Applies the collection's headers and inherited auth to `request`.
/// Enabled request headers win case-insensitively over collection headers.
/// Auth resolves request, then nearest folder first, then collection.
pub(crate) fn apply_collection_request(
    request: &mut Request,
    settings: &CollectionSettings,
    groups: &[crate::domain::group::Group],
) {
    rustman_core::domain::collection::merge_collection_headers(
        &mut request.headers,
        &settings.headers,
    );
    let chain = folder_auth_chain(groups, request.group_id.as_ref().map(|g| g.as_str()));
    let folder_refs: Vec<&_> = chain.iter().collect();
    let collection = settings.auth.to_auth_settings();
    request.auth = resolve_auth_settings(&request.auth, &folder_refs, Some(&collection));
    request.accept_invalid_certs = settings.resolve_accept_invalid_certs(request.accept_invalid_certs);
}

/// Sends the active tab the way [`Runner::run`] does, split where the app
/// has to touch its state: the pre-request scripts run here, the send runs
/// as a task, and the test scripts run when its result arrives.
pub(crate) fn send_request(state: &mut AppState) -> Task<Message> {
    let global_script = state.global_pre_request_editor.text();
    let mut model = state.tabs.active_tab().to_request();
    let collection = state
        .collections
        .iter()
        .find(|c| c.id == model.collection_id.as_str())
        .map(|c| c.settings_or_default());
    if let Some(settings) = &collection {
        apply_collection_request(&mut model, settings, &state.groups);
    }
    // The other scopes are read from the workspace before the scripts run;
    // the environment is the one the scripts may change, so it is layered
    // separately through `prepare_chain`.
    let script_chain = scripting::RequestScripts::load(state, &model);
    let folders = script_chain.folder_scripts();
    let chain = script_chain.chain(&folders, &[]);
    let scope = state.scope_for(&model, None);
    let env = state.environments.iter_mut().find(|e| e.is_active);
    let env_id = env.as_ref().map(|e| e.id.clone());
    let ScopedScripts {
        outcome: scripts,
        ..
    } = prepare_chain(&Engine, &global_script, &chain, &mut model, &scope, env);
    scripting::save_env_changes(state, env_id.as_deref(), &scripts);
    scripting::save_collection_changes(state, model.collection_id.as_str(), &scripts);
    let runtime_vars = scripts.runtime_vars.clone();
    let tab = state.tabs.active_tab_mut();
    tab.set_script_logs(scripts.logs);
    tab.script_error.clone_from(&scripts.error);
    tab.test_results.clear();
    if let Some(error) = scripts.error {
        fail_before_sending(state, error);
        return Task::none();
    }
    let active_env = state.active_env().cloned();
    let mut scope = state.scope_for(&model, active_env.as_ref());
    for (name, value) in &runtime_vars {
        scope.set_runtime_var(name, value);
    }
    let proxy = state.proxy_for_collection(Some(model.collection_id.as_str()));
    let client = match state.http_for_with(&proxy, model.accept_invalid_certs) {
        Ok(client) => client,
        Err(e) => {
            fail_before_sending(state, format!("Couldn't set up the HTTP client: {e}"));
            return Task::none();
        }
    };

    let tab = state.tabs.active_tab_mut();
    tab.is_loading = true;
    tab.response = None;
    tab.reset_response_preview();
    tab.viewer_processing = false;
    let (generation, cancel) = tab.jobs.start(JobKind::Request);
    tab.sse.begin(generation);
    let sse_slot: SseReceiverSlot = tab.sse.receiver_slot();

    let tab_id = tab.id.clone();
    let mut options = options_for(state.request_timeout(), &model);
    options.proxy = proxy;
    let transport = ReqwestTransport::with_token_cache(client, state.token_cache.clone());

    Task::perform(
        async move {
            let start = std::time::Instant::now();
            let opened = tokio::select! {
                biased;
                _ = cancel.cancelled() => None,
                opened = transport.open(model.resolve_in(&scope), &options) => Some(opened),
            };
            let Some(opened) = opened else {
                return SendOutcome::Cancelled;
            };
            let duration = start.elapsed();
            match opened {
                Ok(OpenedResponse::Response(response)) => SendOutcome::Response(HttpResult {
                    tab_id,
                    env_id,
                    request: model,
                    runtime_vars,
                    response: HttpResponse::from(Execution {
                        duration,
                        outcome: Ok(response),
                    }),
                }),
                Ok(OpenedResponse::EventStream(stream)) => {
                    let crate::services::http::SseStream {
                        status,
                        reason,
                        headers,
                        redirects,
                        events,
                    } = stream;
                    if let Ok(mut slot) = sse_slot.lock() {
                        *slot = Some(events);
                    }
                    SendOutcome::EventStream {
                        tab_id,
                        generation,
                        response: sse_metadata(status, reason, headers, redirects, duration),
                    }
                }
                Err(error) => SendOutcome::Response(HttpResult {
                    tab_id,
                    env_id,
                    request: model,
                    runtime_vars,
                    response: HttpResponse::from(Execution {
                        duration,
                        outcome: Err(error),
                    }),
                }),
            }
        },
        move |outcome| match outcome {
            SendOutcome::Response(result) => Message::App(AppMsg::HttpResponse {
                generation,
                result: Box::new(result),
            }),
            SendOutcome::EventStream {
                tab_id,
                generation,
                response,
            } => Message::App(AppMsg::SseOpened {
                generation,
                tab_id,
                response: Box::new(response),
            }),
            SendOutcome::Cancelled => Message::App(AppMsg::Noop),
        },
    )
}

/// Sends the fixed GraphQL introspection query to the active request's URL,
/// with its headers, auth, collection settings, variables and proxy. The
/// result is transient schema state on the tab (see `AppMsg::GraphQlIntrospected`).
pub(crate) fn introspect_graphql(state: &mut AppState) -> Task<Message> {
    use rustman_core::domain::request::{BodyType, HttpMethod};
    use rustman_core::graphql::INTROSPECTION_QUERY;
    use rustman_core::run::HttpTransport as _;

    let tab = state.tabs.active_tab();
    let tab_id = tab.id.clone();
    let mut model = tab.to_request();
    if model.url.trim().is_empty() {
        let tab = state.tabs.active_tab_mut();
        tab.jobs.cancel(JobKind::Introspection);
        tab.graphql
            .fail_introspection("Enter a GraphQL endpoint URL before introspecting.".to_owned());
        return Task::none();
    }
    if let Some(settings) = state
        .collections
        .iter()
        .find(|c| c.id == model.collection_id.as_str())
        .map(|c| c.settings_or_default())
    {
        apply_collection_request(&mut model, &settings, &state.groups);
    }
    let proxy = state.proxy_for_collection(Some(model.collection_id.as_str()));
    let client = match state.http_for_with(&proxy, model.accept_invalid_certs) {
        Ok(client) => client,
        Err(error) => {
            let tab = state.tabs.active_tab_mut();
            tab.jobs.cancel(JobKind::Introspection);
            tab.graphql
                .fail_introspection(format!("Couldn't set up the HTTP client: {error}"));
            return Task::none();
        }
    };
    let active_env = state.active_env().cloned();
    let scope = state.scope_for(&model, active_env.as_ref());
    let mut options = options_for(state.request_timeout(), &model);
    options.proxy = proxy;
    let transport = ReqwestTransport::with_token_cache(client, state.token_cache.clone());

    let tab = state.tabs.active_tab_mut();
    tab.graphql.begin_introspection();
    let (generation, cancel) = tab.jobs.start(JobKind::Introspection);
    Task::perform(
        async move {
            let mut probe = model;
            probe.method = HttpMethod::Post;
            probe.body.kind = BodyType::GraphQL.into();
            probe.body.text = INTROSPECTION_QUERY.to_owned();
            probe.body.graphql_variables.clear();
            probe.body.graphql_operation.clear();
            let result = tokio::select! {
                biased;
                _ = cancel.cancelled() => return AppMsg::Noop,
                result = async {
                    let resolved = probe.resolve_in(&scope);
                    match transport.send(resolved, &options).await {
                        Ok(response) => rustman_core::graphql::parse_introspection_response(
                            response.status,
                            &String::from_utf8_lossy(&response.body),
                        ),
                        Err(error) => Err(format!("GraphQL introspection failed: {error}")),
                    }
                } => result,
            };
            AppMsg::GraphQlIntrospected {
                generation,
                tab_id,
                result,
            }
        },
        Message::App,
    )
}

fn send_options(timeout: Duration) -> SendOptions {
    SendOptions { timeout, ..SendOptions::default() }
}

/// The options a request is sent with: the app's timeout as the default, with
/// the request's own timeout, redirects and URL encoding on top.
fn options_for(
    timeout: Duration,
    model: &rustman_core::domain::model::Request,
) -> SendOptions {
    request_options(send_options(timeout), model)
}

/// Where a saved request lives.
pub(crate) struct Placement {
    pub collection_id: String,
    pub group_id: Option<String>,
    pub sort_order: i64,
}

impl Placement {
    /// After the last request directly in `group_id`, or in the collection's
    /// root without one.
    pub(crate) fn last_in(state: &AppState, collection_id: String, group_id: Option<String>) -> Self {
        let parent = group_id.as_deref().unwrap_or(&collection_id);
        let sort_order = state
            .requests
            .get(&collection_id)
            .map_or(0, |reqs| crate::app::tree::next_request_order(reqs, parent, group_id.is_none()));
        Self {
            collection_id,
            group_id,
            sort_order,
        }
    }
}

/// The request tab `tab_id` is saved as and where it lives, while that
/// place still exists. A request missing from a live collection goes back
/// to its root.
pub(crate) fn current_placement(state: &AppState, tab_id: &str) -> Option<(String, Placement)> {
    let (collection_id, request_id) = state.tabs.tabs.iter().find(|t| t.id == tab_id)?.saved_as.clone()?;
    if !state.collections.iter().any(|c| c.id == collection_id) {
        return None;
    }
    let existing = state.requests.get(&collection_id).and_then(|reqs| reqs.iter().find(|r| r.id == request_id));
    let placement = match existing {
        Some(r) if r.group_id.as_ref().is_some_and(|g| !state.groups.iter().any(|x| &x.id == g)) => return None,
        Some(r) => Placement {
            collection_id,
            group_id: r.group_id.clone(),
            sort_order: r.sort_order,
        },
        None => Placement::last_in(state, collection_id, None),
    };
    Some((request_id, placement))
}

/// Writes tab `tab_id` as request `request_id` at `placement`, binds the
/// tab to it and reveals it in the tree.
pub(crate) fn save_request(state: &mut AppState, tab_id: &str, request_id: String, placement: Placement) -> Task<Message> {
    let Some(tab) = state.tabs.get_mut(tab_id) else {
        return Task::none();
    };
    let mut model = tab.to_request();
    model.id = request_id.clone().into();
    model.collection_id = placement.collection_id.clone().into();
    model.group_id = placement.group_id.clone().map(Into::into);
    model.sort_order = placement.sort_order;
    let mut req = SavedRequest::from(model);
    // Metadata a tab doesn't carry stays with the saved request.
    if let Some(existing) = state
        .requests
        .get(&placement.collection_id)
        .and_then(|requests| requests.iter().find(|r| r.id == request_id))
    {
        req.description.clone_from(&existing.description);
        req.examples.clone_from(&existing.examples);
    }
    tab.saved_as = Some((placement.collection_id.clone(), request_id.clone()));
    tab.last_edit = None;
    // Saved once the write is queued; one that fails marks the tab unsaved
    // again (`AppMsg::RequestSaveFailed`).
    match &state.store {
        Some(store) if store.writable() => {
            tab.modified = false;
            state.status_message = Some("Saved!".to_owned());
            let (tab_id, request) = (tab_id.to_owned(), Box::new(req.clone()));
            store.write_with(
                move |store| store.apply(&[Change::PutRequest(request)]),
                move |error| Message::App(AppMsg::RequestSaveFailed { tab_id, error }),
            );
        }
        Some(_) => state.status_message = Some("Couldn't save the request: this window is read-only".to_owned()),
        None => state.status_message = Some("Couldn't save the request: the database isn't open".to_owned()),
    }
    let bucket = state.requests.entry(placement.collection_id.clone()).or_default();
    match bucket.iter_mut().find(|r| r.id == request_id) {
        Some(existing) => *existing = req,
        None => bucket.push(req),
    }
    reveal(state, &placement);
    Task::none()
}

fn reveal(state: &mut AppState, placement: &Placement) {
    let Some(mut current) = placement.group_id.clone() else {
        state.sidebar.expanded.insert(placement.collection_id.clone());
        return;
    };
    for _ in 0..=state.groups.len() {
        state.sidebar.expanded.insert(current.clone());
        let Some(g) = state.groups.iter().find(|g| g.id == current) else {
            break;
        };
        if g.parent_is_collection {
            state.sidebar.expanded.insert(g.parent_id.clone());
            break;
        }
        current = g.parent_id.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::environment::AppEnvironment;
    use crate::domain::request::{BodyType, HttpMethod, KeyValue};
    use crate::state::tabs::make_code_editor;
    use crate::test_support::{TempDir, serve_once};

    #[test]
    fn scripts_shape_the_request_that_is_sent_and_test_what_was_sent() {
        let dir = TempDir::new("send-with-scripts");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.environments = vec![AppEnvironment {
            id: "env".into(),
            name: "env".into(),
            variables: vec![crate::domain::environment::EnvVariable::new("token".into(), "old".into())],
            is_active: true,
            color: None,
            parent_id: None,
        }];
        let (url, server) = serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..]);
        let tab = state.tabs.active_tab_mut();
        tab.url = url;
        tab.method = HttpMethod::Post;
        tab.body_type = BodyType::Text;
        tab.reset_body_editor("typed");
        tab.headers = vec![KeyValue {
            id: "h".into(),
            key: "X-Token".into(),
            value: "{{token}}".into(),
            enabled: true,
        }];
        tab.pre_request_editor = make_code_editor("set_env(\"token\", \"new\")\nset_body(\"sent\")", "txt");
        tab.test_editor = make_code_editor("test(\"saw the sent body\", body() == \"sent\")", "txt");

        let task = send_request(&mut state);
        crate::app::settle(&mut state, task);

        let tab = state.tabs.active_tab();
        assert_eq!(tab.response.as_ref().and_then(|r| r.error.clone()), None);
        let wire = server.join().unwrap();
        assert!(wire.to_ascii_lowercase().contains("x-token: new"), "set_env then {{{{token}}}}: {wire}");
        assert!(wire.ends_with("\r\n\r\nsent"), "set_body is what goes out: {wire}");
        assert_eq!(tab.script_error, None);
        let results: Vec<_> = tab.test_results.iter().map(|t| (t.name.as_str(), t.passed)).collect();
        assert_eq!(results, [("saw the sent body", true)], "body() in a test is the body sent");
    }

    #[test]
    fn oauth2_variables_resolve_from_saved_auth_and_cached_tokens() {
        use crate::domain::collection::{Collection, CollectionAuth, CollectionSettings};
        use crate::domain::request::AuthType;
        use rustman_core::domain::model::OAuth2Token;
        use rustman_core::vars::substitute_in;

        let dir = TempDir::new("send-oauth2-variable");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.collections = vec![Collection {
            description: String::new(),
            id: "col".into(),
            name: "Col".into(),
            created_at: 0,
            source: None,
            variables: Vec::new(),
            settings: Some(Box::new(CollectionSettings {
                auth: CollectionAuth {
                    auth_type: AuthType::OAuth2,
                    oauth2_token_id: "saved".into(),
                    oauth2_access_token: "saved-token".into(),
                    ..CollectionAuth::default()
                },
                ..CollectionSettings::default()
            })),
            tags: Vec::new(),
        }];
        let request = state.tabs.active_tab().to_request();
        let scope = state.scope_for(&request, None);
        assert_eq!(
            substitute_in("Bearer {{$oauth2.saved.access_token}}", &scope),
            "Bearer saved-token"
        );

        state.token_cache.insert(
            "id:saved".into(),
            OAuth2Token {
                access_token: "cached-token".into(),
                refresh_token: String::new(),
                expires_at: 0,
            },
        );
        state.token_cache.insert(
            "id:fetched".into(),
            OAuth2Token {
                access_token: "fresh-token".into(),
                refresh_token: String::new(),
                expires_at: 0,
            },
        );
        let scope = state.scope_for(&request, None);
        assert_eq!(
            substitute_in(
                "{{$oauth2.saved.access_token}} {{$oauth2.fetched.access_token}} {{$oauth2.missing.access_token}}",
                &scope
            ),
            "cached-token fresh-token {{$oauth2.missing.access_token}}"
        );
    }

    #[test]
    fn a_request_s_own_settings_override_the_app_defaults() {
        let dir = TempDir::new("send-with-request-settings");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let (url, server) = serve_once(
            &b"HTTP/1.1 302 Found\r\nLocation: /elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"[..],
        );
        let tab = state.tabs.active_tab_mut();
        tab.url = url;
        tab.follow_redirects = Some(false);
        tab.timeout_ms = Some(5_000);

        let options = options_for(state.request_timeout(), &state.tabs.active_tab().to_request());
        assert_eq!(options.timeout, Duration::from_secs(5));
        assert!(!options.follow_redirects);

        let task = send_request(&mut state);
        crate::app::settle(&mut state, task);

        let tab = state.tabs.active_tab();
        let response = tab.response.as_ref().expect("a response");
        assert_eq!(response.error, None);
        assert_eq!(response.status, 302, "the redirect was not followed");
        server.join().unwrap();
    }

    /// Variables resolve across every scope on the wire, the nearest layer
    /// winning: process env < global < collection < environment (parent,
    /// then the active one) < folder (outer, then inner) < request < runtime
    /// (set by a pre-request script).
    #[test]
    fn every_scope_resolves_on_the_wire_highest_layer_wins() {
        use crate::domain::collection::Collection;
        use crate::domain::environment::EnvVariable;
        use crate::domain::group::Group;
        let dir = TempDir::new("send-scopes");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let (url, server) = serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..]);
        let host = url.trim_start_matches("http://").to_owned();
        state.global_variables.insert("host".into(), host.clone());
        state.global_variables.insert("area".into(), "global".into());
        state.global_variables.insert("level".into(), "global".into());
        state.collections = vec![Collection {
            description: String::new(),
            id: "col".into(),
            name: "Col".into(),
            created_at: 0,
            source: None,
            settings: None,
            variables: vec![
                EnvVariable::new("area".into(), "collection".into()),
                EnvVariable::new("level".into(), "collection".into()),
                EnvVariable::new("from_collection".into(), "yes".into()),
            ],
            tags: Vec::new(),
        }];
        state.groups = vec![
            Group {
                description: String::new(),
                id: "outer".into(),
                parent_id: "col".into(),
                parent_is_collection: true,
                name: "Outer".into(),
                sort_order: 0,
                variables: vec![
                    EnvVariable::new("level".into(), "outer".into()),
                    EnvVariable::new("from_folder".into(), "outer-folder".into()),
                ],
                auth: None,
                tags: Vec::new(),
                scripts: Default::default(),
            },
            Group {
                description: String::new(),
                id: "inner".into(),
                parent_id: "outer".into(),
                parent_is_collection: false,
                name: "Inner".into(),
                sort_order: 0,
                variables: vec![
                    EnvVariable::new("level".into(), "inner".into()),
                    EnvVariable::new("from_folder".into(), "inner-folder".into()),
                ],
                auth: None,
                tags: Vec::new(),
                scripts: Default::default(),
            },
        ];
        state.environments = vec![
            AppEnvironment {
                id: "parent-env".into(),
                name: "Parent".into(),
                variables: vec![
                    EnvVariable::new("level".into(), "parent-env".into()),
                    EnvVariable::new("from_parent".into(), "ancestor".into()),
                ],
                is_active: false,
                color: None,
                parent_id: None,
            },
            AppEnvironment {
                id: "child-env".into(),
                name: "Child".into(),
                variables: vec![EnvVariable::new("from_parent".into(), "child".into())],
                is_active: true,
                color: None,
                parent_id: Some("parent-env".into()),
            },
        ];
        let tab = state.tabs.active_tab_mut();
        tab.url = "http://{{host}}/{{from_collection}}/{{from_folder}}/{{from_parent}}".into();
        tab.saved_as = Some(("col".into(), "req".into()));
        tab.saved_group_id = Some("inner".into());
        tab.request_vars = vec![EnvVariable::new("from_parent".into(), "request".into())];
        tab.headers = vec![
            KeyValue { id: "h1".into(), key: "X-Level".into(), value: "{{level}}".into(), enabled: true },
            KeyValue { id: "h2".into(), key: "X-Area".into(), value: "{{area}}".into(), enabled: true },
            KeyValue { id: "h3".into(), key: "X-Parent".into(), value: "{{from_parent}}".into(), enabled: true },
            KeyValue { id: "h4".into(), key: "X-Guid".into(), value: "{{$guid}}".into(), enabled: true },
        ];

        let task = send_request(&mut state);
        crate::app::settle(&mut state, task);
        let tab = state.tabs.active_tab();
        assert_eq!(tab.response.as_ref().and_then(|r| r.error.clone()), None);
        let wire = server.join().unwrap();
        let lower = wire.to_ascii_lowercase();
        assert!(wire.starts_with("GET /yes/inner-folder/request "), "{wire}");
        assert!(lower.contains("x-level: inner\r\n"), "folder beats env: {wire}");
        assert!(lower.contains("x-area: collection\r\n"), "collection beats global: {wire}");
        assert!(lower.contains("x-parent: request\r\n"), "request beats env: {wire}");
        // A dynamic value was generated: a 36-character UUID, not the literal.
        assert!(!wire.contains("$guid") && lower.contains("x-guid: "), "{wire}");
    }

    #[test]
    fn a_request_without_its_own_timeout_uses_the_app_s() {
        let dir = TempDir::new("send-default-timeout");
        let state = crate::app::scratch_state(dir.path().to_path_buf());
        let options = options_for(state.request_timeout(), &state.tabs.active_tab().to_request());
        assert_eq!(options.timeout, state.request_timeout());
        assert!(options.follow_redirects);
        assert!(!options.encode_url);
    }

    #[test]
    fn a_failed_pre_request_script_shows_this_sends_logs_not_the_last_ones() {
        use rustman_core::script::{ScriptLog, ScriptSource};
        let dir = TempDir::new("send-script-fails");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.global_pre_request_editor = iced::widget::text_editor::Content::with_text("print(\"this send\")");
        let tab = state.tabs.active_tab_mut();
        tab.url = "http://127.0.0.1:9".into();
        tab.pre_request_editor = make_code_editor("set_env(", "txt");
        tab.set_script_logs(vec![ScriptLog { source: ScriptSource::Test, text: "last send".into() }]);
        tab.test_results = vec![crate::state::tabs::TestResult { name: "old".into(), passed: true }];

        let _ = send_request(&mut state);

        let tab = state.tabs.active_tab();
        assert_eq!(tab.script_logs, [ScriptLog { source: ScriptSource::GlobalPreRequest, text: "this send".into() }]);
        assert_eq!(tab.console_editor.text(), "[global pre] this send");
        assert!(tab.test_results.is_empty());
        assert!(tab.script_error.as_deref().is_some_and(|e| e.starts_with("Pre-request script error")));
    }

    #[test]
    fn revealing_a_request_in_a_folder_cycle_ends() {
        use crate::domain::group::Group;
        let dir = TempDir::new("reveal-cycle");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let group = |id: &str, parent: &str| Group {
            description: String::new(),
            id: id.into(),
            parent_id: parent.into(),
            parent_is_collection: false,
            name: id.into(),
            sort_order: 0,
            variables: Vec::new(),
            auth: None,
            tags: Vec::new(),
            scripts: Default::default(),
        };
        state.groups = vec![group("a", "b"), group("b", "a")];
        let placement = Placement { collection_id: "c".into(), group_id: Some("a".into()), sort_order: 0 };

        reveal(&mut state, &placement);

        assert!(state.sidebar.expanded.contains("a") && state.sidebar.expanded.contains("b"));
    }
    #[test]
    fn inherited_auth_only_applies_when_the_request_inherits() {
        use crate::domain::collection::{CollectionAuth, CollectionSettings, SavedRequest};
        use rustman_core::domain::model::AuthKind;
        use rustman_core::domain::request::AuthType;
        use rustman_core::vars::VariableScope;

        let mut settings = CollectionSettings::default();
        settings.auth = CollectionAuth {
            auth_type: AuthType::Bearer,
            bearer_token: "collection-token".into(),
            ..CollectionAuth::default()
        };
        settings.accept_invalid_certs = Some(true);

        let mut inherited: Request = SavedRequest::new_in("col".into(), "r".into()).into();
        inherited.auth.active = AuthKind::Inherit;
        apply_collection_request(&mut inherited, &settings, &[]);
        assert_eq!(inherited.accept_invalid_certs, Some(true));
        let resolved = inherited.resolve_in(&VariableScope::empty());
        assert_eq!(
            resolved.auth.header(),
            Some(("Authorization", "Bearer collection-token".into()))
        );

        let mut override_certs: Request = SavedRequest::new_in("col".into(), "r".into()).into();
        override_certs.accept_invalid_certs = Some(false);
        apply_collection_request(&mut override_certs, &settings, &[]);
        assert_eq!(override_certs.accept_invalid_certs, Some(false));

        let mut explicit: Request = SavedRequest::new_in("col".into(), "r".into()).into();
        explicit.auth.active = AuthKind::Bearer;
        explicit.auth.bearer.token = "request-token".into();
        apply_collection_request(&mut explicit, &settings, &[]);
        let resolved = explicit.resolve_in(&VariableScope::empty());
        assert_eq!(
            resolved.auth.header(),
            Some(("Authorization", "Bearer request-token".into()))
        );
    }

    #[test]
    fn inherited_auth_prefers_the_nearest_folder() {
        use crate::domain::collection::{CollectionAuth, CollectionSettings, SavedRequest};
        use crate::domain::group::Group;
        use rustman_core::domain::model::AuthKind;
        use rustman_core::domain::request::AuthType;
        use rustman_core::vars::VariableScope;

        let mut settings = CollectionSettings::default();
        settings.auth = CollectionAuth {
            auth_type: AuthType::Bearer,
            bearer_token: "collection-token".into(),
            ..CollectionAuth::default()
        };
        let mut outer = Group::new("col".into(), true, "Outer".into(), 0);
        outer.id = "outer".into();
        outer.auth = Some(CollectionAuth {
            auth_type: AuthType::Bearer,
            bearer_token: "outer-token".into(),
            ..CollectionAuth::default()
        });
        let mut inner = Group::new("outer".into(), false, "Inner".into(), 0);
        inner.id = "inner".into();
        inner.auth = Some(CollectionAuth {
            auth_type: AuthType::Bearer,
            bearer_token: "inner-token".into(),
            ..CollectionAuth::default()
        });
        let groups = [outer, inner];

        let mut in_inner: Request = SavedRequest::new_in("col".into(), "r".into()).into();
        in_inner.auth.active = AuthKind::Inherit;
        in_inner.group_id = Some("inner".into());
        apply_collection_request(&mut in_inner, &settings, &groups);
        assert_eq!(
            in_inner.resolve_in(&VariableScope::empty()).auth.header(),
            Some(("Authorization", "Bearer inner-token".into()))
        );

        let mut in_outer: Request = SavedRequest::new_in("col".into(), "r".into()).into();
        in_outer.auth.active = AuthKind::Inherit;
        in_outer.group_id = Some("outer".into());
        apply_collection_request(&mut in_outer, &settings, &groups);
        assert_eq!(
            in_outer.resolve_in(&VariableScope::empty()).auth.header(),
            Some(("Authorization", "Bearer outer-token".into()))
        );

        // A folder with no auth defers to the collection.
        let mut bare = Group::new("col".into(), true, "Bare".into(), 0);
        bare.id = "bare".into();
        let mut at_root: Request = SavedRequest::new_in("col".into(), "r".into()).into();
        at_root.auth.active = AuthKind::Inherit;
        at_root.group_id = Some("bare".into());
        apply_collection_request(&mut at_root, &settings, &[bare]);
        assert_eq!(
            at_root.resolve_in(&VariableScope::empty()).auth.header(),
            Some(("Authorization", "Bearer collection-token".into()))
        );
    }

    #[test]
    fn collection_headers_auth_scripts_and_tests_apply_to_a_sent_request() {
        use crate::domain::collection::{
            Collection, CollectionAuth, CollectionScripts, CollectionSettings,
        };
        use crate::domain::request::AuthType;
        let dir = TempDir::new("send-with-collection-settings");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let (url, server) = serve_once(
            &b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..],
        );
        let mut settings = CollectionSettings::default();
        settings.headers = vec![
            KeyValue {
                id: "ch1".into(),
                key: "X-Request".into(),
                value: "from-collection".into(),
                enabled: true,
            },
            KeyValue {
                id: "ch2".into(),
                key: "X-Collection".into(),
                value: "one".into(),
                enabled: true,
            },
            KeyValue {
                id: "ch3".into(),
                key: "X-Off".into(),
                value: "two".into(),
                enabled: false,
            },
        ];
        settings.auth = CollectionAuth {
            auth_type: AuthType::Bearer,
            bearer_token: "collection-token".into(),
            ..CollectionAuth::default()
        };
        settings.scripts = CollectionScripts {
            pre_request: "print(\"collection pre\")\nset_body(\"from collection\")".into(),
            post_response: "test(\"post\", true)".into(),
        };
        settings.tests = "test(\"collection\", true)".into();
        state.collections = vec![Collection {
            description: String::new(),
            id: "col".into(),
            name: "Col".into(),
            created_at: 0,
            source: None,
            variables: Vec::new(),
            settings: Some(Box::new(settings)),
            tags: Vec::new(),
        }];
        let tab = state.tabs.active_tab_mut();
        tab.url = url;
        tab.method = HttpMethod::Post;
        tab.body_type = BodyType::Text;
        tab.reset_body_editor("typed");
        tab.saved_as = Some(("col".into(), "req".into()));
        tab.auth_type = AuthType::Inherit;
        tab.headers = vec![KeyValue {
            id: "h".into(),
            key: "X-REQUEST".into(),
            value: "from-request".into(),
            enabled: true,
        }];
        tab.test_editor = make_code_editor("test(\"request\", true)", "txt");

        let task = send_request(&mut state);
        crate::app::settle(&mut state, task);

        let tab = state.tabs.active_tab();
        assert_eq!(tab.response.as_ref().and_then(|r| r.error.clone()), None);
        let wire = server.join().unwrap();
        let lower = wire.to_ascii_lowercase();
        assert!(lower.contains("x-request: from-request\r\n"), "{wire}");
        assert!(!lower.contains("x-request: from-collection"), "{wire}");
        assert!(lower.contains("x-collection: one\r\n"), "{wire}");
        assert!(!lower.contains("x-off:"), "{wire}");
        assert!(lower.contains("authorization: bearer collection-token\r\n"), "{wire}");
        assert!(wire.ends_with("\r\n\r\nfrom collection"), "{wire}");
        assert_eq!(
            tab.script_logs,
            [rustman_core::script::ScriptLog {
                source: rustman_core::script::ScriptSource::CollectionPreRequest,
                text: "collection pre".into()
            }]
        );
        let results: Vec<_> = tab
            .test_results
            .iter()
            .map(|t| (t.name.as_str(), t.passed))
            .collect();
        assert_eq!(
            results,
            [("post", true), ("request", true), ("collection", true)]
        );
    }

    #[test]
    fn folder_scripts_flow_and_collection_variables_run_on_a_single_send() {
        use crate::domain::collection::{
            Collection, CollectionScripts, CollectionSettings, ScriptFlow,
        };
        use crate::domain::environment::EnvVariable;
        use crate::domain::group::Group;
        use crate::domain::model::Scripts;

        let dir = TempDir::new("send-folder-scripts");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let (url, server) = serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..]);

        let mut collection = Collection::new("Col".into());
        collection.id = "col".into();
        collection.variables = vec![EnvVariable::new("tenant".into(), "old".into())];
        collection.settings = Some(Box::new(CollectionSettings {
            scripts: CollectionScripts {
                pre_request:
                    "set_header(\"X-Collection-Pre\", \"1\")\nprint(\"collection pre\")"
                        .into(),
                post_response: "test(\"collection post\", true)".into(),
            },
            tests: "test(\"collection test\", true)".into(),
            script_flow: ScriptFlow::Sequential,
            ..CollectionSettings::default()
        }));
        state.collections = vec![collection];

        let mut outer = Group::new("col".into(), true, "Outer".into(), 0);
        outer.id = "outer".into();
        outer.scripts = Scripts {
            pre_request: "set_header(\"X-Outer-Pre\", \"1\")\nprint(\"outer pre\")".into(),
            post_response: "test(\"outer post\", true)".into(),
            test: "test(\"outer test\", true)".into(),
        };
        let mut inner = Group::new("outer".into(), false, "Inner".into(), 0);
        inner.id = "inner".into();
        inner.scripts = Scripts {
            pre_request: "set_header(\"X-Inner-Pre\", \"1\")\nprint(\"inner pre\")\nset_collection_var(\"folder_var\", \"yes\")".into(),
            post_response: "test(\"inner post\", true)\nset_collection_var(\"tenant\", \"from-post\")".into(),
            test: "test(\"inner test\", env(\"tenant\") == \"from-post\")".into(),
        };
        state.groups = vec![outer, inner];

        let tab = state.tabs.active_tab_mut();
        tab.url = url;
        tab.saved_as = Some(("col".into(), "req".into()));
        tab.saved_group_id = Some("inner".into());
        tab.pre_request_editor = make_code_editor("print(\"request pre\")", "txt");
        tab.post_response_editor = make_code_editor("test(\"request post\", true)", "txt");
        tab.test_editor = make_code_editor(
            "test(\"request test\", env(\"tenant\") == \"from-post\" && env(\"folder_var\") == \"yes\")",
            "txt",
        );

        let task = send_request(&mut state);
        crate::app::settle(&mut state, task);

        let tab = state.tabs.active_tab();
        assert_eq!(tab.response.as_ref().and_then(|r| r.error.clone()), None);
        let wire = server.join().unwrap().to_ascii_lowercase();
        assert!(wire.contains("x-collection-pre: 1\r\n"), "{wire}");
        assert!(wire.contains("x-outer-pre: 1\r\n"), "{wire}");
        assert!(wire.contains("x-inner-pre: 1\r\n"), "{wire}");
        assert_eq!(
            tab.script_logs
                .iter()
                .map(|log| log.text.as_str())
                .collect::<Vec<_>>(),
            ["collection pre", "outer pre", "inner pre", "request pre"]
        );
        let results: Vec<_> = tab
            .test_results
            .iter()
            .map(|t| (t.name.as_str(), t.passed))
            .collect();
        assert_eq!(
            results,
            [
                ("collection post", true),
                ("outer post", true),
                ("inner post", true),
                ("request post", true),
                ("collection test", true),
                ("outer test", true),
                ("inner test", true),
                ("request test", true),
            ]
        );
        let value = |key: &str| {
            state.collections[0]
                .variables
                .iter()
                .find(|v| v.key == key)
                .map(|v| v.value.as_str())
        };
        assert_eq!(value("tenant"), Some("from-post"));
        assert_eq!(value("folder_var"), Some("yes"));
    }

    #[test]
    fn an_event_stream_response_opens_live_and_appends_events_until_eof() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::time::Duration;

        use futures_util::StreamExt;

        use crate::message::{AppMsg, Message, SseMsg};
        use crate::services::http::SseEvent;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a local port");
        let url = format!("http://{}", listener.local_addr().expect("local address"));
        let (send_second, wait_second) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("a client connects");
            stream
                .set_read_timeout(Some(Duration::from_secs(30)))
                .expect("set a read timeout");
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            while !raw.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = stream.read(&mut buf).expect("read the request");
                assert!(n > 0, "client closed before sending the request");
                raw.extend_from_slice(&buf[..n]);
            }
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
            stream.write_all(b"data: one\n\n").unwrap();
            stream.flush().unwrap();
            wait_second.recv().expect("the first event is read before the second is written");
            stream
                .write_all(b"event: tick\nid: 2\ndata: two\n\n")
                .unwrap();
            stream.flush().unwrap();
            String::from_utf8_lossy(&raw).into_owned()
        });

        let dir = TempDir::new("send-sse");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.tabs.active_tab_mut().url = url;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a test runtime");
        runtime.block_on(async {
            let task = send_request(&mut state);
            let actions: Vec<_> = iced_runtime::task::into_stream(task)
                .expect("the send task has a stream")
                .collect()
                .await;
            let mut opened = false;
            for action in actions {
                let iced_runtime::Action::Output(message) = action else {
                    continue;
                };
                opened |= matches!(message, Message::App(AppMsg::SseOpened { .. }));
                let next = crate::app::update::update(&mut state, message);
                assert!(
                    iced_runtime::task::into_stream(next).is_none(),
                    "opening an SSE response needs no follow-up task"
                );
            }
            assert!(opened, "the send reported the event-stream handshake");

            let tab = state.tabs.active_tab();
            assert!(tab.sse.active, "the stream waits for its subscription");
            assert!(tab.is_loading, "Send stays Cancel while the stream is open");
            let response = tab.response.as_ref().expect("headers show before events");
            assert_eq!((response.status, response.status_text.as_str()), (200, "OK"));
            assert_eq!(
                response.headers.get("content-type").map(String::as_str),
                Some("text/event-stream; charset=utf-8")
            );
            assert_eq!(response.error, None);
            assert_eq!(response.body, "");
            let tab_id = tab.id.clone();
            let generation = tab.sse.generation;
            let slot = tab.sse.receiver_slot();

            let mut events = slot
                .lock()
                .unwrap()
                .take()
                .expect("the send parked the event receiver");
            let first = tokio::time::timeout(Duration::from_secs(5), events.recv())
                .await
                .expect("first event arrives")
                .expect("the stream stays open")
                .expect("no read error");
            assert_eq!(first.data, "one");
            let _ = crate::app::update::update(
                &mut state,
                Message::Sse(SseMsg::Event {
                    tab_id: tab_id.clone(),
                    generation,
                    event: first,
                }),
            );
            send_second.send(()).expect("server still waiting");

            let second = tokio::time::timeout(Duration::from_secs(5), events.recv())
                .await
                .expect("second event arrives")
                .expect("the stream stays open")
                .expect("no read error");
            assert_eq!(
                second,
                SseEvent {
                    event: Some("tick".into()),
                    id: Some("2".into()),
                    data: "two".into(),
                }
            );
            let _ = crate::app::update::update(
                &mut state,
                Message::Sse(SseMsg::Event {
                    tab_id: tab_id.clone(),
                    generation,
                    event: second,
                }),
            );
            assert!(
                tokio::time::timeout(Duration::from_secs(5), events.recv())
                    .await
                    .expect("EOF arrives")
                    .is_none(),
                "the channel closes at EOF"
            );
            let _ = crate::app::update::update(
                &mut state,
                Message::Sse(SseMsg::Closed { tab_id, generation }),
            );

            let tab = state.tabs.active_tab();
            assert!(!tab.sse.active && !tab.is_loading, "EOF ends the stream");
            let response = tab.response.as_ref().unwrap();
            assert_eq!(
                response.body,
                "data: one\n\nevent: tick\nid: 2\ndata: two\n\n"
            );
            assert_eq!(response.body_size, response.body.len());
            assert_eq!(tab.viewer_full, response.body);
        });
        server.join().expect("server thread");
    }

    #[test]
    fn saving_a_tab_keeps_description_and_examples_the_tab_does_not_carry() {
        use crate::domain::collection::{
            Collection, ExampleResponse, ResponseExample, SavedRequest, SavedRequestSnapshot,
        };
        use crate::services::storage;

        let dir = TempDir::new("save-request-metadata");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let collection = Collection {
            description: String::new(),
            id: "api".into(),
            name: "API".into(),
            created_at: 0,
            source: None,
            variables: Vec::new(),
            settings: None,
            tags: Vec::new(),
        };
        storage::create_collection(&state.db(), &collection).unwrap();
        state.collections.push(collection);
        let mut request = SavedRequest::new_in("api".into(), "List pets".into());
        request.id = "req".into();
        request.url = "https://api.example.com/pets".into();
        request.description = "Lists every pet".into();
        request.examples.push(ResponseExample::new(
            "Happy path".into(),
            SavedRequestSnapshot::from(&request),
            ExampleResponse {
                status: 200,
                status_text: "OK".into(),
                body: "[]".into(),
                size: 2,
                ..ExampleResponse::default()
            },
        ));
        storage::create_request(&state.db(), &request).unwrap();
        state.requests.insert("api".into(), vec![request.clone()]);
        state.tabs.open_request(&request);
        let tab_id = state.tabs.active_tab().id.clone();
        state.tabs.active_tab_mut().url = "https://api.example.com/pets?page=2".into();
        state.tabs.active_tab_mut().accept_invalid_certs = Some(true);

        let task = save_request(
            &mut state,
            &tab_id,
            "req".into(),
            Placement {
                collection_id: "api".into(),
                group_id: None,
                sort_order: 0,
            },
        );
        crate::app::settle(&mut state, task);

        let saved = &state.requests["api"][0];
        assert_eq!(saved.url, "https://api.example.com/pets?page=2");
        assert_eq!(saved.accept_invalid_certs, Some(true));
        assert_eq!(saved.description, "Lists every pet");
        assert_eq!(saved.examples.len(), 1);
        assert_eq!(saved.examples[0].name, "Happy path");
        let stored = storage::get_requests(&state.db(), "api").unwrap();
        assert_eq!(stored[0].accept_invalid_certs, Some(true));
        assert_eq!(stored[0].description, "Lists every pet");
        assert_eq!(stored[0].examples.len(), 1);
    }
}

#[cfg(test)]
mod graphql_tests {
    use super::*;
    use crate::domain::collection::{Collection, CollectionSettings};
    use crate::domain::environment::{AppEnvironment, EnvVariable};
    use crate::domain::request::{AuthType, BodyType, HttpMethod, KeyValue};
    use crate::jobs::JobKind;
    use crate::message::{AppMsg, Message, RequestMsg};
    use crate::state::tabs::make_code_editor;
    use crate::test_support::{TempDir, graphql_schema, graphql_schema_json, serve_once};
    use rustman_core::graphql::INTROSPECTION_QUERY;

    fn http_json(body: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        )
        .into_bytes()
    }

    fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
        head.lines().skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim()
                .eq_ignore_ascii_case(name)
                .then(|| value.trim())
        })
    }

    #[test]
    fn introspection_sends_the_fixed_query_with_the_request_context() {
        let dir = TempDir::new("graphql-introspect");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let (url, server) = serve_once(http_json(&graphql_schema_json()));
        let mut collection = Collection::new("API".into());
        collection.id = "api".into();
        collection.settings = Some(Box::new(CollectionSettings {
            headers: vec![KeyValue {
                id: "collection-header".into(),
                key: "X-Collection".into(),
                value: "yes".into(),
                enabled: true,
            }],
            ..CollectionSettings::default()
        }));
        state.collections.push(collection);
        state.environments = vec![AppEnvironment {
            id: "env".into(),
            name: "Local".into(),
            variables: vec![EnvVariable::new("endpoint".into(), url)],
            is_active: true,
            color: None,
            parent_id: None,
        }];
        let tab = state.tabs.active_tab_mut();
        tab.saved_as = Some(("api".into(), "req".into()));
        tab.url = "{{endpoint}}".into();
        // What the regular Send would use must not leak into introspection.
        tab.method = HttpMethod::Get;
        tab.body_type = BodyType::Json;
        tab.reset_body_editor("{\"not\":\"the introspection body\"}");
        tab.graphql_variables_editor = make_code_editor("not json", "json");
        tab.graphql_operation = "Old".into();
        tab.headers = vec![KeyValue {
            id: "trace".into(),
            key: "X-Trace".into(),
            value: "{{trace}}".into(),
            enabled: true,
        }];
        tab.request_vars = vec![EnvVariable::new("trace".into(), "abc".into())];
        tab.auth_type = AuthType::Bearer;
        tab.bearer_token = "secret-token".into();

        let task =
            crate::app::update::update(&mut state, Message::Request(RequestMsg::GraphQlIntrospect));
        crate::app::settle(&mut state, task);

        let wire = server.join().expect("server thread");
        let (head, body) = wire.split_once("\r\n\r\n").expect("complete request");
        assert!(head.starts_with("POST / HTTP/1.1"), "{head}");
        assert_eq!(header(head, "content-type"), Some("application/json"));
        assert_eq!(header(head, "authorization"), Some("Bearer secret-token"));
        assert_eq!(header(head, "x-collection"), Some("yes"));
        assert_eq!(header(head, "x-trace"), Some("abc"));
        let sent: serde_json::Value = serde_json::from_str(body).expect("JSON body");
        assert_eq!(sent["query"], INTROSPECTION_QUERY);
        assert!(sent.get("variables").is_none());
        assert!(sent.get("operationName").is_none());

        let tab = state.tabs.active_tab();
        let schema = tab.graphql.schema.as_ref().expect("schema parsed");
        let query_fields: Vec<&str> = schema
            .query_fields()
            .iter()
            .map(|field| field.name.as_str())
            .collect();
        assert_eq!(query_fields, ["user", "health"]);
        assert!(!tab.graphql.loading);
        assert_eq!(tab.graphql.error, None);
        assert!(!tab.modified, "introspection does not edit the request");
        assert!(
            !state.session_dirty,
            "introspection and its result are transient"
        );
    }

    #[test]
    fn a_failed_refresh_keeps_the_previous_schema_and_shows_the_error() {
        let dir = TempDir::new("graphql-introspect-error");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.tabs.active_tab_mut().graphql.set_schema(graphql_schema());
        let error_body = r#"{"errors":[{"message":"Introspection is disabled"}]}"#;
        let (url, server) = serve_once(http_json(error_body));
        state.tabs.active_tab_mut().url = url;

        let task = introspect_graphql(&mut state);
        assert!(
            state.tabs.active_tab().graphql.loading,
            "loading shows while the request runs"
        );
        crate::app::settle(&mut state, task);
        server.join().expect("server thread");

        let tab = state.tabs.active_tab();
        assert!(!tab.graphql.loading);
        assert_eq!(
            tab.graphql.error.as_deref(),
            Some("GraphQL errors: Introspection is disabled")
        );
        assert!(tab.graphql.schema.is_some(), "the old schema stays usable");
    }

    #[test]
    fn introspecting_without_a_url_reports_it_without_sending() {
        let dir = TempDir::new("graphql-no-url");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let tab_id = state.tabs.active_tab().id.clone();
        let (stale, token) = state
            .tabs
            .active_tab_mut()
            .jobs
            .start(JobKind::Introspection);
        state.tabs.active_tab_mut().url.clear();

        let task = introspect_graphql(&mut state);
        assert!(iced_runtime::task::into_stream(task).is_none());
        assert!(
            token.is_cancelled(),
            "an early error still cancels the introspection in flight"
        );
        let tab = state.tabs.active_tab();
        assert!(!tab.graphql.loading);
        assert!(
            tab.graphql
                .error
                .as_deref()
                .is_some_and(|error| error.contains("Enter a GraphQL endpoint URL")),
            "{:?}",
            tab.graphql.error
        );

        let stale_result = Message::App(AppMsg::GraphQlIntrospected {
            generation: stale,
            tab_id,
            result: Ok(graphql_schema()),
        });
        let _ = crate::app::update::update(&mut state, stale_result);
        assert!(
            state.tabs.active_tab().graphql.schema.is_none(),
            "the cancelled introspection's late result is dropped"
        );
    }

    #[test]
    fn a_restarted_introspection_supersedes_the_previous_result() {
        let dir = TempDir::new("graphql-introspection-stale");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let tab_id = state.tabs.active_tab().id.clone();
        state.tabs.active_tab_mut().url = "http://127.0.0.1:9/graphql".into();
        let (stale, token) = state
            .tabs
            .active_tab_mut()
            .jobs
            .start(JobKind::Introspection);

        let task = introspect_graphql(&mut state);
        assert!(token.is_cancelled(), "a new introspection cancels the in-flight one");
        drop(task);
        let (current, _) = state
            .tabs
            .active_tab_mut()
            .jobs
            .start(JobKind::Introspection);

        let stale_result = Message::App(AppMsg::GraphQlIntrospected {
            generation: stale,
            tab_id: tab_id.clone(),
            result: Ok(graphql_schema()),
        });
        let _ = crate::app::update::update(&mut state, stale_result);
        assert!(
            state.tabs.active_tab().graphql.schema.is_none(),
            "the superseded result is dropped"
        );

        let current_result = Message::App(AppMsg::GraphQlIntrospected {
            generation: current,
            tab_id,
            result: Err("socket hang up".into()),
        });
        let _ = crate::app::update::update(&mut state, current_result);
        let tab = state.tabs.active_tab();
        assert!(!tab.graphql.loading);
        assert_eq!(tab.graphql.error.as_deref(), Some("socket hang up"));
        assert!(tab.graphql.schema.is_none());
    }
}
